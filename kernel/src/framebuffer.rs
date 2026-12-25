#[derive(Clone, Copy)]
pub enum PixelFormat {
    Rgb,
    Bgr,
    Bitmask { red: u32, green: u32, blue: u32 },
}

#[derive(Clone, Copy)]
pub struct FrameBufferInfo {
    pub address: *mut u32,
    pub size: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixelFormat,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    pub const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }
}

/// What `FrameBuffer::copy_bgrx8888_changed` found.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dirty {
    Unavailable,
    Clean,
    Region {
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    },
}

pub struct FrameBuffer {
    /// The desktop's back buffer: writes are noted in `damage`.
    tracked: bool,
    address: *mut u32,
    pixels: usize,
    width: usize,
    height: usize,
    stride: usize,
    format: PixelFormat,
}

/// Screen brightness in percent, applied as pixels are copied to the screen.
static BRIGHTNESS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);
static BRIGHTNESS_SHOWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);

static BRIGHTNESS_WANTED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);

/// Full brightness for the boot screen, whatever the saved level.
static FULL_HOLD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Holds the screen at full brightness (the boot screen), or goes back to
/// the level last asked for.
pub fn hold_full_brightness(on: bool) {
    FULL_HOLD.store(on, core::sync::atomic::Ordering::Relaxed);
    let wanted = BRIGHTNESS_WANTED.load(core::sync::atomic::Ordering::Relaxed);
    set_brightness(wanted.min(100) as u8);
}

/// Uses the panel's real backlight when a display driver offers one, and
/// dims pixels as they are copied otherwise.
pub fn set_brightness(percent: u8) {
    let percent = percent.clamp(5, 100) as u32;
    BRIGHTNESS_WANTED.store(percent, core::sync::atomic::Ordering::Relaxed);
    let percent = if FULL_HOLD.load(core::sync::atomic::Ordering::Relaxed) {
        100
    } else {
        percent
    };
    #[cfg(feature = "linux-drivers")]
    let percent = if crate::linux::set_backlight(percent) {
        100
    } else {
        percent
    };
    BRIGHTNESS.store(percent, core::sync::atomic::Ordering::Relaxed);
}

/// True while brightness is applied to pixels as they are copied out.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
pub fn software_dimming() -> bool {
    BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed) < 100
}

/// Applies the brightness again, after a display driver took the screen.
#[cfg_attr(not(feature = "linux-drivers"), allow(dead_code))]
pub fn reapply_brightness() {
    set_brightness(BRIGHTNESS_WANTED.load(core::sync::atomic::Ordering::Relaxed) as u8);
}

fn dim_pixel(value: u32, percent: u32) -> u32 {
    if percent >= 100 {
        return value;
    }
    let scale = |shift: u32| (((value >> shift) & 0xff) * percent / 100) << shift;
    (value & 0xff00_0000) | scale(16) | scale(8) | scale(0)
}

/// What the desktop's back buffer holds, in square tiles: a frame then puts
/// back only the wallpaper it painted over and sends the screen only what it
/// touched, instead of every pixel of it twice. Only the bootstrap processor
/// draws there, so plain loads and stores do.
pub mod damage {
    use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

    pub const TILE: usize = 64;
    /// Tiles per side, so a screen of up to 4096 pixels either way.
    pub const GRID: usize = 64;
    /// Tiles that differ from the wallpaper.
    static PAINTED: [AtomicU64; GRID] = [const { AtomicU64::new(u64::MAX) }; GRID];
    /// Tiles written since the last `take`.
    static TOUCHED: [AtomicU64; GRID] = [const { AtomicU64::new(u64::MAX) }; GRID];
    /// Which wallpaper the unpainted tiles show.
    static BASE: AtomicU64 = AtomicU64::new(0);

    /// `(x, y, width, height)` in pixels.
    pub type Area = (usize, usize, usize, usize);

    fn set(grid: &[AtomicU64; GRID], (x, y, width, height): Area) {
        if width == 0 || height == 0 {
            return;
        }
        let (left, right) = (x / TILE, (x + width - 1) / TILE);
        if right >= GRID {
            return;
        }
        let bits = (u64::MAX >> (GRID - 1 - (right - left))) << left;
        let rows = y / TILE..=((y + height - 1) / TILE).min(GRID - 1);
        for row in grid.iter().take(*rows.end() + 1).skip(*rows.start()) {
            let held = row.load(Relaxed);
            if held & bits != bits {
                row.store(held | bits, Relaxed);
            }
        }
    }

    /// Something other than the wallpaper was drawn over `area`.
    pub fn painted(area: Area) {
        set(&PAINTED, area);
        set(&TOUCHED, area);
    }

    /// `painted` for one pixel.
    #[inline(always)]
    pub fn painted_pixel(x: usize, y: usize) {
        let bit = 1u64 << (x / TILE % 64);
        if let (Some(painted), Some(touched)) = (PAINTED.get(y / TILE), TOUCHED.get(y / TILE)) {
            let (held, sent) = (painted.load(Relaxed), touched.load(Relaxed));
            if held & sent & bit == 0 {
                painted.store(held | bit, Relaxed);
                touched.store(sent | bit, Relaxed);
            }
        }
    }

    /// `area` changed, back to what the wallpaper has there.
    pub fn touched(area: Area) {
        set(&TOUCHED, area);
    }

    /// The next `take` covers the whole screen.
    pub fn touch_all() {
        for row in &TOUCHED {
            row.store(u64::MAX, Relaxed);
        }
    }

    /// Starts a frame on wallpaper `key`: the tiles to copy in row `row` come
    /// from `repaint`. False when the buffer shows another one, so all of it
    /// has to be copied.
    pub fn same_base(key: u64) -> bool {
        BASE.swap(key, Relaxed) == key
    }

    /// The tiles of row `row` that no longer show the wallpaper; they count
    /// as showing it, and as touched, from now on.
    pub fn repaint(row: usize) -> u64 {
        let bits = PAINTED.get(row).map_or(0, |row| row.swap(0, Relaxed));
        if let Some(touched) = TOUCHED.get(row) {
            touched.store(touched.load(Relaxed) | bits, Relaxed);
        }
        bits
    }

    /// The areas touched since the last call, at most `areas.len()` of them,
    /// as bands from top to bottom. Their widths are multiples of `step`
    /// where the screen allows it.
    pub fn take(width: usize, height: usize, areas: &mut [Area]) -> usize {
        let rows = height.div_ceil(TILE).min(GRID);
        let mut grid = [0u64; GRID];
        for (bits, row) in grid.iter_mut().zip(&TOUCHED) {
            *bits = row.swap(0, Relaxed);
        }
        bands(grid.get(..rows).unwrap_or(&[]), width, height, areas)
    }

    fn bands(rows: &[u64], width: usize, height: usize, areas: &mut [Area]) -> usize {
        let columns = width.div_ceil(TILE).clamp(1, GRID);
        let inside = u64::MAX >> (GRID - columns);
        // Tile columns and rows of each band: left, right, top, bottom.
        let mut bands = [(0usize, 0usize, 0usize, 0usize); GRID];
        let mut count = 0usize;
        for (row, bits) in rows.iter().enumerate() {
            let bits = bits & inside;
            if bits == 0 {
                continue;
            }
            let (left, right) = (
                bits.trailing_zeros() as usize,
                64 - bits.leading_zeros() as usize,
            );
            if let Some(last) = count.checked_sub(1).and_then(|last| bands.get_mut(last)) {
                let joined = (last.0.min(left), last.1.max(right), last.2, row + 1);
                let size =
                    |band: &(usize, usize, usize, usize)| (band.1 - band.0) * (band.3 - band.2);
                let apart = size(last) + right - left;
                if count == areas.len() || size(&joined) * 4 <= apart * 5 {
                    *last = joined;
                    continue;
                }
            }
            if let Some(band) = bands.get_mut(count) {
                *band = (left, right, row, row + 1);
                count += 1;
            }
        }
        for (area, band) in areas.iter_mut().zip(bands.iter().take(count)) {
            let (x, y) = (band.0 * TILE, band.2 * TILE);
            *area = (
                x,
                y,
                (band.1 * TILE).min(width) - x,
                (band.3 * TILE).min(height) - y,
            );
        }
        count.min(areas.len())
    }

    /// Every touched tile lies in exactly the bands, and bands stay inside
    /// the screen.
    #[cfg(feature = "boot-test")]
    pub fn self_test() -> bool {
        let (width, height) = (2880usize, 1800usize);
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut kept = true;
        for round in 0..500 {
            let mut rows = [0u64; 29];
            for row in rows.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                if seed % 5 < round % 5 {
                    *row = 1 << (seed >> 8 & 63) | 1 << (seed >> 16 & 63);
                }
            }
            let mut areas = [(0, 0, 0, 0); 8];
            let count = bands(&rows, width, height, &mut areas);
            for (index, bits) in rows.iter().enumerate() {
                for column in (0..45).filter(|column| bits & (1 << column) != 0) {
                    kept &= areas.iter().take(count).any(|&(x, y, w, h)| {
                        (x..x + w).contains(&(column * TILE))
                            && (y..y + h).contains(&(index * TILE))
                    });
                }
            }
            kept &= areas
                .iter()
                .take(count)
                .all(|&(x, y, w, h)| w > 0 && h > 0 && x + w <= width && y + h <= height);
        }
        kept && bands(&[0; 29], width, height, &mut [(0, 0, 0, 0); 8]) == 0
    }
}

impl FrameBuffer {
    pub unsafe fn new(info: FrameBufferInfo) -> Self {
        Self {
            tracked: false,
            address: info.address,
            pixels: info.size / core::mem::size_of::<u32>(),
            width: info.width,
            height: info.height,
            stride: info.stride,
            format: info.format,
        }
    }

    /// Moves the screen to other memory, such as the framebuffer a display
    /// driver set a mode on.
    ///
    /// # Safety
    /// As for `new`.
    pub unsafe fn retarget(&mut self, info: FrameBufferInfo) {
        *self = unsafe { Self::new(info) };
    }

    /// Notes this buffer's writes in `damage`: it is the desktop's back buffer.
    pub fn track(&mut self) {
        const LIMIT: usize = damage::TILE * damage::GRID;
        self.tracked = self.width <= LIMIT && self.height <= LIMIT;
        if !self.tracked {
            damage::touch_all();
        }
    }

    pub fn tracked(mut self) -> Self {
        self.track();
        self
    }

    /// The brightness is not the one the screen was last drawn with.
    pub fn brightness_changed(&self) -> bool {
        use core::sync::atomic::Ordering::Relaxed;
        BRIGHTNESS.load(Relaxed) != BRIGHTNESS_SHOWN.load(Relaxed)
    }

    /// Notes a write past this type (the graphics chip's, a raw copy).
    pub fn note(&self, x: i32, y: i32, width: i32, height: i32) {
        if !self.tracked {
            return;
        }
        let clamp = |value: i32, limit: usize| value.clamp(0, limit as i32) as usize;
        let (left, top) = (clamp(x, self.width), clamp(y, self.height));
        let right = clamp(x.saturating_add(width), self.width);
        let bottom = clamp(y.saturating_add(height), self.height);
        damage::painted((
            left,
            top,
            right.saturating_sub(left),
            bottom.saturating_sub(top),
        ));
    }

    /// Makes the buffer show the wallpaper `packed` (known by `key`) again.
    pub fn restore_wallpaper(&mut self, packed: &[u32], key: u64) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if active_pixels > self.pixels || active_pixels > packed.len() {
            return false;
        }
        if !self.tracked || !damage::same_base(key) {
            for row in 0..damage::GRID {
                damage::repaint(row);
            }
            damage::touch_all();
            return self.blit_packed(packed);
        }
        for tile_row in 0..self.height.div_ceil(damage::TILE) {
            let mut bits = damage::repaint(tile_row);
            let top = tile_row * damage::TILE;
            let height = damage::TILE.min(self.height - top);
            while bits != 0 {
                let first = bits.trailing_zeros() as usize;
                let run = (bits >> first).trailing_ones() as usize;
                bits &= !((u64::MAX >> (64 - run)) << first);
                let left = first * damage::TILE;
                let right = ((first + run) * damage::TILE).min(self.width);
                if left < right {
                    self.blit_packed_region(packed, left, top, right - left, height);
                }
            }
        }
        true
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn info(&self) -> FrameBufferInfo {
        FrameBufferInfo {
            address: self.address,
            size: self.pixels.saturating_mul(core::mem::size_of::<u32>()),
            width: self.width,
            height: self.height,
            stride: self.stride,
            format: self.format,
        }
    }

    pub fn pack_color(&self, color: Color) -> u32 {
        self.pack(color)
    }

    /// Converts every visible pixel (`width * height`, tightly packed - NOT
    /// `stride * height`, since a GPU resource's backing memory has no row
    /// padding) into B8G8R8X8 bytes in `destination`:
    /// `VIRTIO_GPU_FORMAT_B8G8R8X8_UNORM`'s exact memory layout, so
    /// `virtio_gpu`'s resource stays correct regardless of which native
    /// `PixelFormat` the firmware's GOP actually reported, and regardless of
    /// whether this framebuffer's `stride` happens to exceed its `width`.
    /// Returns false (does nothing) if `destination` is too small.
    pub fn copy_bgrx8888(&self, destination: &mut [u8]) -> bool {
        let Some(bytes) = self
            .width
            .checked_mul(self.height)
            .and_then(|p| p.checked_mul(4))
        else {
            return false;
        };
        if destination.len() < bytes {
            return false;
        }
        for row in 0..self.height {
            let row_base = row * self.stride;
            let destination_base = row * self.width * 4;
            for col in 0..self.width {
                let value = unsafe { core::ptr::read_volatile(self.address.add(row_base + col)) };
                let color = self.unpack(value);
                let offset = destination_base + col * 4;
                destination[offset] = color.blue;
                destination[offset + 1] = color.green;
                destination[offset + 2] = color.red;
                destination[offset + 3] = 0xff;
            }
        }
        true
    }

    /// Like `copy_bgrx8888`, but only rewrites bytes that differ and reports
    /// the bounding box of what changed, so a GPU transfer can be limited to
    /// it.
    pub fn copy_bgrx8888_changed(&self, destination: &mut [u8]) -> Dirty {
        let Some(bytes) = self
            .width
            .checked_mul(self.height)
            .and_then(|p| p.checked_mul(4))
        else {
            return Dirty::Unavailable;
        };
        if destination.len() < bytes {
            return Dirty::Unavailable;
        }
        let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
        for row in 0..self.height {
            let row_base = row * self.stride;
            let destination_base = row * self.width * 4;
            for col in 0..self.width {
                let value = unsafe { core::ptr::read_volatile(self.address.add(row_base + col)) };
                let color = self.unpack(value);
                let offset = destination_base + col * 4;
                let pixel = [color.blue, color.green, color.red, 0xff];
                if destination[offset..offset + 4] != pixel {
                    destination[offset..offset + 4].copy_from_slice(&pixel);
                    left = left.min(col);
                    right = right.max(col);
                    top = top.min(row);
                    bottom = bottom.max(row);
                }
            }
        }
        if left == usize::MAX {
            return Dirty::Clean;
        }
        Dirty::Region {
            x: left,
            y: top,
            width: right - left + 1,
            height: bottom - top + 1,
        }
    }

    /// Reads `width` x `height` pixels at (`x`, `y`) as B,G,R,0xff bytes into
    /// `out`, rows `stride` bytes apart. The region must be on screen.
    pub fn read_bgra_region(
        &self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        out: &mut [u8],
        stride: usize,
    ) {
        // Only a region on screen, into an `out` that holds it.
        let fits_out = height == 0
            || (height - 1)
                .checked_mul(stride)
                .and_then(|start| start.checked_add(width.checked_mul(4)?))
                .is_some_and(|end| end <= out.len());
        if x.saturating_add(width) > self.width
            || y.saturating_add(height) > self.height
            || !fits_out
        {
            return;
        }
        for row in 0..height {
            let base = (y + row) * self.stride + x;
            let line = &mut out[row * stride..row * stride + width * 4];
            for (col, pixel) in line.chunks_exact_mut(4).enumerate() {
                let value = unsafe { core::ptr::read_volatile(self.address.add(base + col)) };
                match self.format {
                    PixelFormat::Bgr => {
                        pixel.copy_from_slice(&(value | 0xff00_0000).to_le_bytes());
                    }
                    _ => {
                        let color = self.unpack(value);
                        pixel.copy_from_slice(&[color.blue, color.green, color.red, 0xff]);
                    }
                }
            }
        }
    }

    /// Writes B,G,R,_ pixels (`source.len() / 4` of them) at (`x`, `y`);
    /// a run that isn't wholly on screen is not drawn.
    pub fn write_bgra_row(&mut self, x: usize, y: usize, source: &[u8]) {
        if y >= self.height || x.saturating_add(source.len() / 4) > self.width {
            return;
        }
        if self.tracked {
            damage::painted((x, y, source.len() / 4, 1));
        }
        let base = y * self.stride + x;
        for (col, pixel) in source.chunks_exact(4).enumerate() {
            let value = match self.format {
                PixelFormat::Bgr => u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0]),
                _ => self.pack(Color::rgb(pixel[2], pixel[1], pixel[0])),
            };
            unsafe { core::ptr::write_volatile(self.address.add(base + col), value) };
        }
    }

    pub fn blit_packed(&mut self, packed: &[u32]) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if active_pixels > self.pixels || active_pixels > packed.len() {
            return false;
        }
        // SAFETY: both hold `active_pixels`, checked above.
        unsafe {
            core::ptr::copy_nonoverlapping(packed.as_ptr(), self.address, active_pixels);
        }
        true
    }

    /// Same as `blit_packed` but restricted to a sub-rectangle of `packed`
    /// (which must share this framebuffer's stride/height layout).
    pub fn blit_packed_region(
        &mut self,
        packed: &[u32],
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if active_pixels > self.pixels
            || active_pixels > packed.len()
            || x.saturating_add(width) > self.stride
            || y.saturating_add(height) > self.height
        {
            return false;
        }
        if self.tracked {
            damage::touched((x, y, width, height));
        }
        for row in 0..height {
            let start = (y + row) * self.stride + x;
            let Some(from) = packed.get(start..start + width) else {
                return false;
            };
            // SAFETY: the run lies inside the frame, checked above.
            unsafe {
                core::ptr::copy_nonoverlapping(from.as_ptr(), self.address.add(start), width);
            }
        }
        true
    }

    pub fn present_full(&mut self, source: &Self, shadow: &mut [u32]) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if self.width != source.width
            || self.height != source.height
            || self.stride != source.stride
            || active_pixels > self.pixels
            || active_pixels > source.pixels
            || active_pixels > shadow.len()
        {
            return false;
        }
        // Dimmed like `present_diff` does it, or the frames after this one
        // would leave parts of it behind.
        let percent = BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed);
        BRIGHTNESS_SHOWN.store(percent, core::sync::atomic::Ordering::Relaxed);
        for (index, slot) in shadow.iter_mut().enumerate().take(active_pixels) {
            let value = unsafe { core::ptr::read(source.address.add(index)) };
            *slot = value;
            unsafe {
                core::ptr::write_volatile(self.address.add(index), dim_pixel(value, percent));
            }
        }
        true
    }

    pub fn present_diff(&mut self, source: &Self, shadow: &mut [u32]) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if self.width != source.width
            || self.height != source.height
            || self.stride != source.stride
            || active_pixels > self.pixels
            || active_pixels > source.pixels
            || active_pixels > shadow.len()
        {
            return false;
        }
        let percent = BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed);
        let changed =
            BRIGHTNESS_SHOWN.swap(percent, core::sync::atomic::Ordering::Relaxed) != percent;
        if self.stride == 0 {
            return false;
        }
        for (row, shown) in shadow[..active_pixels].chunks_mut(self.stride).enumerate() {
            let start = row * self.stride;
            // SAFETY: a row of `source`, which holds `active_pixels`.
            let wanted =
                unsafe { core::slice::from_raw_parts(source.address.add(start), shown.len()) };
            // Most rows of most frames are the same as before.
            if !changed && *shown == *wanted {
                continue;
            }
            for (column, (slot, &value)) in shown.iter_mut().zip(wanted).enumerate() {
                if changed || *slot != value {
                    *slot = value;
                    // SAFETY: inside this frame's `active_pixels`.
                    unsafe {
                        core::ptr::write_volatile(
                            self.address.add(start + column),
                            dim_pixel(value, percent),
                        );
                    }
                }
            }
        }
        true
    }

    /// `present_diff` limited to a `width` x `height` block at (`x`, `y`): the
    /// rest of the screen is known not to have changed.
    pub fn present_diff_region(
        &mut self,
        source: &Self,
        shadow: &mut [u32],
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if self.width != source.width
            || self.height != source.height
            || self.stride != source.stride
            || active_pixels > self.pixels
            || active_pixels > source.pixels
            || active_pixels > shadow.len()
            || x.saturating_add(width) > self.width
            || y.saturating_add(height) > self.height
        {
            return false;
        }
        let percent = BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed);
        if BRIGHTNESS_SHOWN.load(core::sync::atomic::Ordering::Relaxed) != percent {
            return self.present_diff(source, shadow);
        }
        for row in y..y + height {
            let start = row * self.stride + x;
            for (index, shown) in shadow.iter_mut().enumerate().skip(start).take(width) {
                let value = unsafe { core::ptr::read(source.address.add(index)) };
                if *shown != value {
                    *shown = value;
                    unsafe {
                        core::ptr::write_volatile(
                            self.address.add(index),
                            dim_pixel(value, percent),
                        );
                    }
                }
            }
        }
        true
    }

    /// Nearest-neighbour scaled copy of XRGB8888 pixels: destination column
    /// `i` takes source column `columns[i]`, row `j` source row `rows[j]`.
    /// False (nothing written) unless pixels are stored as XRGB8888.
    ///
    /// # Safety
    /// Every mapped source pixel must be readable.
    pub unsafe fn copy_xrgb_mapped(
        &mut self,
        x: usize,
        y: usize,
        source: *const u32,
        source_stride: usize,
        columns: &[u16],
        rows: &[u16],
    ) -> bool {
        let (width, height) = (columns.len(), rows.len());
        if !matches!(self.format, PixelFormat::Bgr)
            || x.saturating_add(width) > self.width
            || y.saturating_add(height) > self.height
            || (y + height).saturating_sub(1).saturating_mul(self.stride) + x + width > self.pixels
        {
            return false;
        }
        if self.tracked {
            damage::painted((x, y, width, height));
        }
        for (row, &source_row) in rows.iter().enumerate() {
            let from = unsafe { source.add(source_row as usize * source_stride) };
            let to = unsafe { self.address.add((y + row) * self.stride + x) };
            for (column, &source_column) in columns.iter().enumerate() {
                unsafe { *to.add(column) = *from.add(source_column as usize) };
            }
        }
        true
    }

    /// Copies XRGB8888 rows in as they are, when this framebuffer stores
    /// pixels that way (false otherwise, and nothing is written).
    ///
    /// # Safety
    /// `source` must be readable for `height` rows of `source_stride` pixels.
    pub unsafe fn copy_xrgb_rows(
        &mut self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
        source: *const u32,
        source_stride: usize,
    ) -> bool {
        if !matches!(self.format, PixelFormat::Bgr)
            || x.saturating_add(width) > self.width
            || y.saturating_add(height) > self.height
            || (y + height).saturating_sub(1).saturating_mul(self.stride) + x + width > self.pixels
        {
            return false;
        }
        if self.tracked {
            damage::painted((x, y, width, height));
        }
        for row in 0..height {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    source.add(row * source_stride),
                    self.address.add((y + row) * self.stride + x),
                    width,
                );
            }
        }
        true
    }

    pub fn restore_region(&mut self, shadow: &[u32], x: i32, y: i32, width: usize, height: usize) {
        for row in 0..height as i32 {
            let py = y + row;
            if py < 0 || py as usize >= self.height {
                continue;
            }
            for col in 0..width as i32 {
                let px = x + col;
                if px < 0 || px as usize >= self.width {
                    continue;
                }
                let index = py as usize * self.stride + px as usize;
                if index < shadow.len() {
                    let percent = BRIGHTNESS.load(core::sync::atomic::Ordering::Relaxed);
                    self.write(px as usize, py as usize, dim_pixel(shadow[index], percent));
                }
            }
        }
    }

    pub fn present_from(&mut self, source: &Self) -> bool {
        let active_pixels = self.stride.saturating_mul(self.height);
        if self.width != source.width
            || self.height != source.height
            || self.stride != source.stride
            || active_pixels > self.pixels
            || active_pixels > source.pixels
        {
            return false;
        }
        // SAFETY: both hold `active_pixels`, checked above.
        unsafe {
            core::ptr::copy_nonoverlapping(source.address, self.address, active_pixels);
        }
        true
    }

    pub fn clear(&mut self, color: Color) {
        self.rectangle(0, 0, self.width as i32, self.height as i32, color);
    }

    pub fn vertical_gradient(&mut self, top: Color, bottom: Color) {
        let divisor = self.height.saturating_sub(1).max(1) as u32;
        for y in 0..self.height {
            let amount = y as u32;
            let color = Color::rgb(
                interpolate(top.red, bottom.red, amount, divisor),
                interpolate(top.green, bottom.green, amount, divisor),
                interpolate(top.blue, bottom.blue, amount, divisor),
            );
            self.rectangle(0, y as i32, self.width as i32, 1, color);
        }
    }

    pub fn pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 {
            return;
        }
        let x = x as usize;
        let y = y as usize;
        if x >= self.width || y >= self.height {
            return;
        }
        self.write(x, y, self.pack(color));
    }

    pub fn blend(&mut self, x: i32, y: i32, color: Color, alpha: u8) {
        if x < 0 || y < 0 {
            return;
        }
        let x = x as usize;
        let y = y as usize;
        if x >= self.width || y >= self.height {
            return;
        }
        let current = self.unpack(self.read(x, y));
        let alpha = alpha as u16;
        let inverse = 255 - alpha;
        let result = Color::rgb(
            ((current.red as u16 * inverse + color.red as u16 * alpha) / 255) as u8,
            ((current.green as u16 * inverse + color.green as u16 * alpha) / 255) as u8,
            ((current.blue as u16 * inverse + color.blue as u16 * alpha) / 255) as u8,
        );
        self.write(x, y, self.pack(result));
    }

    /// `blend` over a horizontal run, with the same rounding, for big fills.
    pub fn blend_span(&mut self, x: i32, y: i32, length: i32, color: Color, alpha: u8) {
        if alpha == 0 || y < 0 || y as usize >= self.height {
            return;
        }
        let start = x.max(0) as usize;
        let end = (x.saturating_add(length).max(0) as usize).min(self.width);
        let row_start = (y as usize)
            .saturating_mul(self.stride)
            .saturating_add(start);
        if start >= end || row_start.saturating_add(end - start) > self.pixels {
            return;
        }
        if self.tracked {
            damage::painted((start, y as usize, end - start, 1));
        }
        if matches!(self.format, PixelFormat::Bitmask { .. }) {
            for px in start..end {
                self.blend(px as i32, y, color, alpha);
            }
            return;
        }
        // RGB and BGR keep 8-bit channels in the low three bytes, so the
        // blend can work on the packed value whatever the order.
        let packed = self.pack(color);
        // SAFETY: checked against `pixels` above.
        let row =
            unsafe { core::slice::from_raw_parts_mut(self.address.add(row_start), end - start) };
        if alpha == 255 {
            crate::arch::pixels::fill(row, packed);
        } else {
            crate::arch::pixels::blend(row, packed, alpha);
        }
    }

    /// Row `y` from `x` as 0x00RRGGBB into `out` (black outside the screen).
    pub fn read_xrgb_row(&self, x: i32, y: i32, out: &mut [u32]) {
        let n = out.len();
        let inside = x >= 0 && y >= 0 && (y as usize) < self.height && x as usize + n <= self.width;
        let start = (y.max(0) as usize)
            .saturating_mul(self.stride)
            .saturating_add(x.max(0) as usize);
        if !inside
            || start.saturating_add(n) > self.pixels
            || matches!(self.format, PixelFormat::Bitmask { .. })
        {
            for (index, value) in out.iter_mut().enumerate() {
                *value = self.color_at(x + index as i32, y).map_or(0, |c| {
                    (c.red as u32) << 16 | (c.green as u32) << 8 | c.blue as u32
                });
            }
            return;
        }
        // SAFETY: the run lies inside the frame (checked above).
        let row = unsafe { core::slice::from_raw_parts(self.address.add(start), n) };
        if matches!(self.format, PixelFormat::Bgr) {
            for (value, pixel) in out.iter_mut().zip(row) {
                *value = pixel & 0x00ff_ffff;
            }
        } else {
            for (value, pixel) in out.iter_mut().zip(row) {
                *value = (pixel & 0xff) << 16 | (pixel & 0xff00) | (pixel >> 16 & 0xff);
            }
        }
    }

    /// Writes a run of 0xAARRGGBB from `x` on row `y`, the top byte being
    /// coverage: 255 replaces, 0 skips, anything else blends.
    pub fn put_coverage_row(&mut self, x: i32, y: i32, values: &[u32]) {
        let n = values.len();
        let inside = x >= 0 && y >= 0 && (y as usize) < self.height && x as usize + n <= self.width;
        let start = (y.max(0) as usize)
            .saturating_mul(self.stride)
            .saturating_add(x.max(0) as usize);
        if !inside
            || start.saturating_add(n) > self.pixels
            || matches!(self.format, PixelFormat::Bitmask { .. })
        {
            for (index, value) in values.iter().enumerate() {
                let coverage = (value >> 24) as u8;
                let color = Color::rgb((value >> 16) as u8, (value >> 8) as u8, *value as u8);
                match coverage {
                    0 => {}
                    255 => self.pixel(x + index as i32, y, color),
                    _ => self.blend(x + index as i32, y, color, coverage),
                }
            }
            return;
        }
        if self.tracked {
            damage::painted((x as usize, y as usize, n, 1));
        }
        let swap = !matches!(self.format, PixelFormat::Bgr);
        // SAFETY: the run lies inside the frame (checked above).
        let row = unsafe { core::slice::from_raw_parts_mut(self.address.add(start), n) };
        if !swap && crate::arch::pixels::blend_covered(row, values) {
            return;
        }
        for (pixel, value) in row.iter_mut().zip(values) {
            let coverage = value >> 24;
            if coverage == 0 {
                continue;
            }
            let mut color = value & 0x00ff_ffff;
            if swap {
                color = (color & 0xff) << 16 | (color & 0xff00) | (color >> 16 & 0xff);
            }
            if coverage == 255 {
                *pixel = color;
                continue;
            }
            let inverse = 255 - coverage;
            let current = *pixel;
            let c0 = ((current & 0xff) * inverse + (color & 0xff) * coverage) / 255;
            let c1 = ((current >> 8 & 0xff) * inverse + (color >> 8 & 0xff) * coverage) / 255;
            let c2 = ((current >> 16 & 0xff) * inverse + (color >> 16 & 0xff) * coverage) / 255;
            *pixel = c0 | c1 << 8 | c2 << 16;
        }
    }

    pub fn color_at(&self, x: i32, y: i32) -> Option<Color> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(self.unpack(self.read(x as usize, y as usize)))
    }

    pub fn rectangle(&mut self, x: i32, y: i32, width: i32, height: i32, color: Color) {
        if width <= 0 || height <= 0 {
            return;
        }
        let left = x.max(0);
        let top = y.max(0);
        let right = x.saturating_add(width).min(self.width as i32);
        let bottom = y.saturating_add(height).min(self.height as i32);
        let packed = self.pack(color);
        let length = (right - left).max(0) as usize;
        self.note(left, top, right - left, bottom - top);
        for py in top..bottom {
            let start = (py as usize)
                .saturating_mul(self.stride)
                .saturating_add(left as usize);
            if start.saturating_add(length) > self.pixels {
                return;
            }
            // SAFETY: the run lies inside the frame (checked above).
            let row = unsafe { core::slice::from_raw_parts_mut(self.address.add(start), length) };
            crate::arch::pixels::fill(row, packed);
        }
    }

    pub fn rounded_rectangle(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: i32,
        color: Color,
    ) {
        let left = x.max(0);
        let top = y.max(0);
        let right = x.saturating_add(width).min(self.width as i32);
        let bottom = y.saturating_add(height).min(self.height as i32);
        for py in top..bottom {
            for px in left..right {
                if rounded_contains(px, py, x, y, width, height, radius) {
                    self.pixel(px, py, color);
                }
            }
        }
    }

    fn read(&self, x: usize, y: usize) -> u32 {
        let index = y.saturating_mul(self.stride).saturating_add(x);
        if index >= self.pixels {
            return 0;
        }
        unsafe { core::ptr::read_volatile(self.address.add(index)) }
    }

    fn write(&mut self, x: usize, y: usize, value: u32) {
        let index = y.saturating_mul(self.stride).saturating_add(x);
        if index < self.pixels {
            if self.tracked {
                damage::painted_pixel(x, y);
            }
            unsafe {
                core::ptr::write_volatile(self.address.add(index), value);
            }
        }
    }

    fn pack(&self, color: Color) -> u32 {
        match self.format {
            PixelFormat::Rgb => {
                color.red as u32 | (color.green as u32) << 8 | (color.blue as u32) << 16
            }
            PixelFormat::Bgr => {
                color.blue as u32 | (color.green as u32) << 8 | (color.red as u32) << 16
            }
            PixelFormat::Bitmask { red, green, blue } => {
                pack_channel(color.red, red)
                    | pack_channel(color.green, green)
                    | pack_channel(color.blue, blue)
            }
        }
    }

    fn unpack(&self, value: u32) -> Color {
        match self.format {
            PixelFormat::Rgb => Color::rgb(value as u8, (value >> 8) as u8, (value >> 16) as u8),
            PixelFormat::Bgr => Color::rgb((value >> 16) as u8, (value >> 8) as u8, value as u8),
            PixelFormat::Bitmask { red, green, blue } => Color::rgb(
                unpack_channel(value, red),
                unpack_channel(value, green),
                unpack_channel(value, blue),
            ),
        }
    }
}

fn interpolate(start: u8, end: u8, amount: u32, divisor: u32) -> u8 {
    ((start as u32 * (divisor - amount) + end as u32 * amount) / divisor) as u8
}

fn rounded_contains(
    px: i32,
    py: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    radius: i32,
) -> bool {
    if width <= 0 || height <= 0 || px < x || py < y || px >= x + width || py >= y + height {
        return false;
    }
    let radius = radius.max(0).min(width / 2).min(height / 2);
    let cx = if px < x + radius {
        x + radius
    } else if px >= x + width - radius {
        x + width - radius - 1
    } else {
        px
    };
    let cy = if py < y + radius {
        y + radius
    } else if py >= y + height - radius {
        y + height - radius - 1
    } else {
        py
    };
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy <= radius * radius
}

fn pack_channel(value: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    ((value as u32 * maximum + 127) / 255) << shift
}

fn unpack_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    (((value & mask) >> shift) * 255 / maximum) as u8
}
