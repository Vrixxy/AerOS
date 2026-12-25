/* AerOS's PDF viewer: the user's design (Figma 606:47) as an app inside
 * Linux, so no PDF is ever parsed in the kernel. Poppler draws the pages,
 * qpdf writes the changes. Installed as /usr/local/bin/aeros-pdf.
 *
 * gcc -O2 -o aeros-pdf aeros-pdf.c \
 *     $(pkg-config --cflags --libs gtk+-3.0 poppler-glib libqpdf) -lm
 *
 * Sizes are the design's pixels; K turns them into the screen's. */
#include <errno.h>
#include <fcntl.h>
#include <glib/gstdio.h>
#include <gtk/gtk.h>
#include <math.h>
#include <poppler.h>
#include <qpdf/qpdf-c.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define SIDE 192.0 /* the column of page thumbnails */
#define BAR 27.0   /* the grey bar beside it */
#define TAB_RIGHT 379.0
#define TAB_HIGH 44.0
#define TOP 58.0 /* pages scroll under the tools */
#define FIRST 93.0
#define PAGE_LEFT 251.0
#define PAGE_RIGHT 67.0
#define PAGE_MOST 900.0
#define THUMB_TOP 24.0
#define THUMB_STEP 232.0
#define GAP 18.0 /* between two pages */
#define ZOOM_MOST 5.0
#define ZOOM_LEAST 0.25
#define CACHE_BYTES (224u << 20)
#define MOST_PIXELS (24.0 * 1024 * 1024)
#define MOST_BYTES (1u << 30)
#define FONT "CH Dom Round, CH Dom, Inter Variable, DejaVu Sans"
#define PEN 1.6 /* the signature's line, in points */
#define PEN_RED 0.05
#define PEN_GREEN 0.1
#define PEN_BLUE 0.35

typedef struct { double red, green, blue; } Ink;
static struct { Ink window, bar, text, soft, icon, empty, thumb, panel, over; } look;
static const Ink BLUE = { 0, 0.616, 1 };
static double K = 1;

typedef struct { double width, height, top; } Page;
typedef struct { int page, width; cairo_surface_t *picture; guint64 used; } Kept;
typedef struct { int page, width; } Want;
typedef struct { double x, y; } Point;
typedef struct { int page; GArray *points; } Stroke; /* in page points */
typedef struct { int page; PopplerRectangle where; } Hit;
typedef struct { double x, y, w, h; } Box;

enum { TOOL_IN, TOOL_OUT, TOOL_SHARE, TOOL_SIGN, TOOLS, OVER_NOTHING = -1 };
enum { ROW_FIND, ROW_COPY, ROW_PICTURE, ROW_PAGES, ROW_TEXT, ROWS };

static struct {
	GtkWidget *window, *area, *entry;
	char *path, *name;
	GBytes *bytes, *before; /* the file, and what it was before the last change */
	GStatBuf seen;
	PopplerDocument *document;
	char *password;
	Page *pages;
	int count, current;
	double was_wide, total, near_current;
	double zoom, zoom_to, anchor_x, anchor_y;
	double scroll, scroll_to, side, side_to, across, across_to;
	gboolean *chosen;
	int last_chosen;
	enum { IDLE, THUMB, DRAG, BAR_DRAG, TEXT, SIGN } doing;
	double down_x, down_y, x, y, bar_from;
	int over, over_row, drop_at;
	double part;
	gboolean signing, sharing, busy;
	GArray *strokes; /* Stroke */
	int text_page;
	PopplerRectangle text;
	PopplerSelectionStyle text_style;
	GArray *hits; /* Hit */
	int hit, find_page, find_left;
	guint finder;
	GPtrArray *recent; /* paths, when no file was asked for */
	int over_recent;
	enum { ASK_NOTHING, ASK_PASSWORD, ASK_FIND } asking;
	char *trouble; /* why there is nothing to show */
	char *message;
	gint64 message_until, frame;
	guint tick;
} app;

static void say(const char *format, ...) G_GNUC_PRINTF(1, 2);
static gboolean open_file(const char *path);

/* ------------------------------------------------ pages drawn in advance */

static GMutex lock;
static GCond wake;
static GArray *wanted; /* Want, the most urgent first */
static GArray *kept;   /* Kept */
static guint64 uses;
static GBytes *worker_bytes;
static char *worker_password, *worker_path;
static int generation;

static gsize bytes_of(cairo_surface_t *picture)
{
	return (gsize)cairo_image_surface_get_stride(picture) * cairo_image_surface_get_height(picture);
}

static Kept *find_kept(int page, int width)
{
	for (guint i = 0; i < kept->len; i++) {
		Kept *entry = &g_array_index(kept, Kept, i);
		if (entry->page == page && entry->width == width) return entry;
	}
	return NULL;
}

static void drop_kept(void)
{
	for (guint i = 0; i < kept->len; i++) cairo_surface_destroy(g_array_index(kept, Kept, i).picture);
	g_array_set_size(kept, 0);
}

static gboolean redraw(gpointer unused)
{
	(void)unused;
	if (app.area) gtk_widget_queue_draw(app.area);
	return G_SOURCE_REMOVE;
}

static cairo_surface_t *draw_page(PopplerDocument *document, int number, int width)
{
	PopplerPage *page = poppler_document_get_page(document, number);
	if (!page) return NULL;
	double w, h;
	poppler_page_get_size(page, &w, &h);
	if (!(w > 0) || !(h > 0)) { g_object_unref(page); return NULL; }
	double scale = width / w;
	if (width * h * scale > MOST_PIXELS) scale = sqrt(MOST_PIXELS / (w * h));
	cairo_surface_t *picture = cairo_image_surface_create(CAIRO_FORMAT_RGB24,
		MAX(1, (int)(w * scale + 0.5)), MAX(1, (int)(h * scale + 0.5)));
	if (cairo_surface_status(picture) != CAIRO_STATUS_SUCCESS) {
		cairo_surface_destroy(picture); g_object_unref(page); return NULL;
	}
	cairo_t *cr = cairo_create(picture);
	cairo_set_source_rgb(cr, 1, 1, 1);
	cairo_paint(cr);
	cairo_scale(cr, scale, scale);
	poppler_page_render(page, cr);
	cairo_destroy(cr);
	g_object_unref(page);
	return picture;
}

/* Poppler 25.03 crashes on a wrong password for a file in memory, so a locked
 * one is read from the disk (and never changed here). */
static PopplerDocument *open_document(GBytes *bytes, const char *path, const char *password, GError **error)
{
	if (!password) return poppler_document_new_from_bytes(bytes, NULL, error);
	char *uri = g_filename_to_uri(path, NULL, error);
	PopplerDocument *document = uri ? poppler_document_new_from_file(uri, password, error) : NULL;
	g_free(uri);
	return document;
}

/* A document is not safe to use from two threads, so this one opens the file
 * for itself. */
static gpointer worker(gpointer unused)
{
	PopplerDocument *document = NULL;
	int mine = -1;
	(void)unused;
	g_mutex_lock(&lock);
	for (;;) {
		Want next = { -1, 0 };
		for (guint i = 0; i < wanted->len; i++) {
			Want *want = &g_array_index(wanted, Want, i);
			if (!find_kept(want->page, want->width)) { next = *want; break; }
		}
		if (next.page < 0) { g_cond_wait(&wake, &lock); continue; }
		int now = generation;
		GBytes *bytes = mine != now ? g_bytes_ref(worker_bytes) : NULL;
		char *password = mine != now ? g_strdup(worker_password) : NULL;
		char *path = mine != now ? g_strdup(worker_path) : NULL;
		g_mutex_unlock(&lock);
		if (bytes) {
			g_clear_object(&document);
			document = open_document(bytes, path, password, NULL);
			mine = now;
			g_bytes_unref(bytes);
			g_free(password);
			g_free(path);
		}
		cairo_surface_t *picture = document ? draw_page(document, next.page, next.width) : NULL;
		if (!picture) picture = cairo_image_surface_create(CAIRO_FORMAT_RGB24, 1, 1);
		g_mutex_lock(&lock);
		if (now != generation) { cairo_surface_destroy(picture); continue; }
		Kept entry = { next.page, next.width, picture, ++uses };
		g_array_append_val(kept, entry);
		gsize total = 0;
		for (guint i = 0; i < kept->len; i++) total += bytes_of(g_array_index(kept, Kept, i).picture);
		while (total > CACHE_BYTES && kept->len > 1) {
			guint oldest = 0;
			for (guint i = 1; i < kept->len; i++)
				if (g_array_index(kept, Kept, i).used < g_array_index(kept, Kept, oldest).used) oldest = i;
			Kept gone = g_array_index(kept, Kept, oldest);
			if (gone.page == next.page && gone.width == next.width) break;
			total -= bytes_of(gone.picture);
			cairo_surface_destroy(gone.picture);
			g_array_remove_index(kept, oldest);
		}
		g_idle_add(redraw, NULL);
	}
	return NULL;
}

/* The picture of a page that fits `width` best; one of another size while the
 * right one is being drawn. */
static cairo_surface_t *picture_of(int page, int width)
{
	cairo_surface_t *found = NULL;
	Kept *best = NULL;
	g_mutex_lock(&lock);
	for (guint i = 0; i < kept->len; i++) {
		Kept *entry = &g_array_index(kept, Kept, i);
		if (entry->page == page && (!best || abs(entry->width - width) < abs(best->width - width))) best = entry;
	}
	if (best) { best->used = ++uses; found = cairo_surface_reference(best->picture); }
	g_mutex_unlock(&lock);
	return found;
}

static void want(GArray *list)
{
	g_mutex_lock(&lock);
	g_array_set_size(wanted, 0);
	g_array_append_vals(wanted, list->data, list->len);
	g_cond_signal(&wake);
	g_mutex_unlock(&lock);
}

/* ------------------------------------------------ where everything is */

static double wide(void) { return gtk_widget_get_allocated_width(app.area) / K; }
static double high(void) { return gtk_widget_get_allocated_height(app.area) / K; }
static gboolean inside(Box box, double x, double y)
{
	return x >= box.x && x < box.x + box.w && y >= box.y && y < box.y + box.h;
}

/* Every page is as wide as the others, whatever its own size. */
static double page_wide(void) { return CLAMP(wide() - PAGE_LEFT - PAGE_RIGHT, 120, PAGE_MOST) * app.zoom; }

/* Design pixels per point of a page. */
static double unit(int page) { return page_wide() / app.pages[page].width; }

static void lay_out(void)
{
	double top = 0;
	for (int i = 0; i < app.count; i++) {
		app.pages[i].top = top;
		top += app.pages[i].height * unit(i) + GAP;
	}
	app.total = MAX(0, top - GAP);
	app.was_wide = page_wide();
}

static Box page_box(int i)
{
	double w = page_wide();
	double middle = (PAGE_LEFT + wide() - PAGE_RIGHT) / 2;
	return (Box) { middle - w / 2 - app.across, FIRST + app.pages[i].top - app.scroll, w, app.pages[i].height * unit(i) };
}

static double scroll_most(void) { return MAX(0, FIRST + app.total + 24 - high()); }
static double side_most(void) { return MAX(0, THUMB_TOP + app.count * THUMB_STEP - high()); }
static double across_most(void)
{
	return MAX(0, (page_wide() - (wide() - SIDE - BAR - 40)) / 2);
}

static void keep_in(void)
{
	app.scroll_to = CLAMP(app.scroll_to, 0, scroll_most());
	app.side_to = CLAMP(app.side_to, 0, side_most());
	app.across_to = CLAMP(app.across_to, -across_most(), across_most());
}

/* The first page that ends below `y`. */
static int page_at(double y)
{
	int low = 0, up = app.count - 1;
	while (low < up) {
		int middle = (low + up) / 2;
		if (FIRST + app.pages[middle].top - app.scroll + app.pages[middle].height * unit(middle) + GAP <= y) low = middle + 1;
		else up = middle;
	}
	return MAX(low, 0);
}

static Box thumb_box(int i)
{
	double big = CLAMP(1 - fabs(i - app.near_current), 0, 1);
	double w = 108 + 10 * big, h = 152 + 9 * big;
	double scale = MIN(w / app.pages[i].width, h / app.pages[i].height);
	double shift = app.doing == DRAG && i >= app.drop_at ? app.part * 16 : 0;
	double tw = app.pages[i].width * scale, th = app.pages[i].height * scale;
	return (Box) { 101 - tw / 2, THUMB_TOP + i * THUMB_STEP - app.side + shift, tw, th };
}

static int thumb_at(double x, double y)
{
	if (x >= SIDE || app.count == 0) return -1;
	int i = (int)floor((y + app.side - THUMB_TOP) / THUMB_STEP);
	return i >= 0 && i < app.count && inside(thumb_box(i), x, y) ? i : -1;
}

static Box tool_box(int tool)
{
	static const double left[TOOLS] = { 387, 424, 457, 488 };
	return (Box) { left[tool], 3, 25, 25 };
}

static Box share_box(void) { return (Box) { 380, 34, 232, ROWS * 28 + 12 }; }
static Box row_box(int row)
{
	Box all = share_box();
	return (Box) { all.x + 6, all.y + 6 + row * 28, all.w - 12, 28 };
}

static Box scroll_box(void)
{
	double most = scroll_most(), h = high(), long_ = MIN(121, h / 3);
	double y = most > 0 ? app.scroll / most * (h - long_ - 16) + 8 : 8;
	return (Box) { wide() - 18, y, 18, long_ };
}

/* The two buttons under a signature. */
static Box ink_box(int which)
{
	double middle = (SIDE + BAR + wide()) / 2;
	return (Box) { middle - 126 + which * 86, high() - 50, 80, 30 };
}

static Box recent_box(int i) { return (Box) { wide() / 2 - 170, high() / 2 - 40 + i * 34, 340, 30 }; }

static int chosen_count(void)
{
	int found = 0;
	for (int i = 0; i < app.count; i++) found += app.chosen[i];
	return found;
}

/* ------------------------------------------------ drawing */

static void ink(cairo_t *cr, Ink colour, double alpha)
{
	cairo_set_source_rgba(cr, colour.red, colour.green, colour.blue, alpha);
}

static void round_path(cairo_t *cr, Box b, double r)
{
	r = MIN(r, MIN(b.w, b.h) / 2);
	cairo_new_sub_path(cr);
	cairo_arc(cr, b.x + b.w - r, b.y + r, r, -G_PI / 2, 0);
	cairo_arc(cr, b.x + b.w - r, b.y + b.h - r, r, 0, G_PI / 2);
	cairo_arc(cr, b.x + r, b.y + b.h - r, r, G_PI / 2, G_PI);
	cairo_arc(cr, b.x + r, b.y + r, r, G_PI, 1.5 * G_PI);
	cairo_close_path(cr);
}

enum { LEFT, CENTRE };
/* Draws one line of text; too long a line ends in dots. Returns its width. */
static double text(cairo_t *cr, const char *words, double x, double y, double size, double most, int align)
{
	PangoLayout *layout = pango_cairo_create_layout(cr);
	PangoFontDescription *font = pango_font_description_from_string(FONT);
	int w, h;
	pango_font_description_set_absolute_size(font, size * PANGO_SCALE);
	pango_layout_set_font_description(layout, font);
	pango_layout_set_text(layout, words, -1);
	pango_layout_set_single_paragraph_mode(layout, TRUE);
	pango_layout_get_pixel_size(layout, &w, &h);
	if (w > most) {
		pango_layout_set_width(layout, (int)(most * PANGO_SCALE));
		pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_MIDDLE);
		w = (int)most;
	}
	cairo_move_to(cr, align == CENTRE ? x - w / 2.0 : x, align == CENTRE ? y - h / 2.0 : y);
	pango_cairo_show_layout(cr, layout);
	cairo_new_path(cr);
	pango_font_description_free(font);
	g_object_unref(layout);
	return w;
}

/* The screen's own pixels, before the design's scale. */
static cairo_matrix_t screen;

/* A page's picture in `box`; its pixels fall on the screen's when they are
 * drawn at their own size. */
static void paint_page(cairo_t *cr, int page, Box box, double radius)
{
	double x = round(box.x * K), y = round(box.y * K);
	int w = MAX(1, (int)round(box.w * K)), h = MAX(1, (int)round(box.h * K));
	cairo_surface_t *picture = picture_of(page, w);
	cairo_save(cr);
	cairo_set_matrix(cr, &screen);
	round_path(cr, (Box) { x, y, w, h }, radius * K);
	if (picture && cairo_image_surface_get_width(picture) > 1) {
		int pw = cairo_image_surface_get_width(picture), ph = cairo_image_surface_get_height(picture);
		cairo_translate(cr, x, y);
		if (abs(pw - w) > 1 || abs(ph - h) > 1) cairo_scale(cr, (double)w / pw, (double)h / ph);
		cairo_set_source_surface(cr, picture, 0, 0);
		cairo_pattern_set_extend(cairo_get_source(cr), CAIRO_EXTEND_PAD);
		cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_GOOD);
		cairo_set_matrix(cr, &screen);
		cairo_fill(cr);
	} else {
		ink(cr, look.empty, 1);
		cairo_fill(cr);
	}
	cairo_restore(cr);
	if (picture) cairo_surface_destroy(picture);
}

static void draw_tool(cairo_t *cr, int tool)
{
	Box b = tool_box(tool);
	gboolean lit = app.over == tool || (tool == TOOL_SIGN && app.signing) || (tool == TOOL_SHARE && app.sharing);
	if (lit) {
		ink(cr, BLUE, 1);
		round_path(cr, b, 5);
		cairo_fill(cr);
	}
	cairo_save(cr);
	cairo_translate(cr, b.x, b.y);
	if (lit) cairo_set_source_rgb(cr, 1, 1, 1);
	else ink(cr, look.icon, 1);
	cairo_set_line_width(cr, 1.7);
	cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
	cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
	switch (tool) {
	case TOOL_IN:
	case TOOL_OUT:
		cairo_arc(cr, 10.8, 10.8, 6.3, 0, 2 * G_PI);
		cairo_stroke(cr);
		cairo_move_to(cr, 15.5, 15.5);
		cairo_line_to(cr, 20.6, 20.6);
		cairo_move_to(cr, 8, 10.8);
		cairo_line_to(cr, 13.6, 10.8);
		if (tool == TOOL_IN) {
			cairo_move_to(cr, 10.8, 8);
			cairo_line_to(cr, 10.8, 13.6);
		}
		cairo_stroke(cr);
		break;
	case TOOL_SHARE:
		round_path(cr, (Box) { 3.4, 3.4, 18.2, 18.2 }, 5);
		cairo_stroke(cr);
		cairo_move_to(cr, 12.5, 17);
		cairo_line_to(cr, 12.5, 8);
		cairo_move_to(cr, 9.2, 11);
		cairo_line_to(cr, 12.5, 7.7);
		cairo_line_to(cr, 15.8, 11);
		cairo_stroke(cr);
		break;
	default:
		/* The pen: its body, its point, and the line it writes. */
		cairo_move_to(cr, 19.6, 3.6);
		cairo_line_to(cr, 21.8, 5.8);
		cairo_line_to(cr, 11.4, 16.4);
		cairo_line_to(cr, 7.4, 17.8);
		cairo_line_to(cr, 8.9, 14.2);
		cairo_close_path(cr);
		cairo_fill_preserve(cr);
		cairo_set_line_width(cr, 0.8);
		cairo_stroke(cr);
		cairo_set_line_width(cr, 1.2);
		cairo_move_to(cr, 3.4, 21.4);
		cairo_curve_to(cr, 6.5, 18.6, 8.2, 22.8, 10.6, 21);
		cairo_curve_to(cr, 12.4, 19.7, 13.6, 21.9, 16.4, 21.2);
		cairo_stroke(cr);
	}
	cairo_restore(cr);
}

/* Through the middles of the points, bent at each: no corners. */
static void trace(cairo_t *cr, const GArray *points)
{
	const Point *at = (const Point *)points->data;
	cairo_move_to(cr, at[0].x, at[0].y);
	if (points->len == 1) cairo_line_to(cr, at[0].x, at[0].y);
	for (guint j = 1; j < points->len; j++) {
		Point from = at[j - 1], to = at[j];
		Point middle = { (from.x + to.x) / 2, (from.y + to.y) / 2 };
		double px, py;
		cairo_get_current_point(cr, &px, &py);
		cairo_curve_to(cr, px + (from.x - px) * 2 / 3, py + (from.y - py) * 2 / 3,
			middle.x + (from.x - middle.x) * 2 / 3, middle.y + (from.y - middle.y) * 2 / 3, middle.x, middle.y);
		if (j == points->len - 1) cairo_line_to(cr, to.x, to.y);
	}
}

static void draw_strokes(cairo_t *cr, int page)
{
	for (guint i = 0; i < app.strokes->len; i++) {
		Stroke *line = &g_array_index(app.strokes, Stroke, i);
		if (line->page != page || line->points->len == 0) continue;
		trace(cr, line->points);
		cairo_stroke(cr);
	}
}

static void pen(cairo_t *cr)
{
	cairo_set_source_rgb(cr, PEN_RED, PEN_GREEN, PEN_BLUE);
	cairo_set_line_width(cr, PEN);
	cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
	cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
}

static void draw_marks(cairo_t *cr, int i, Box box)
{
	double scale = unit(i);
	cairo_save(cr);
	cairo_rectangle(cr, box.x, box.y, box.w, box.h);
	cairo_clip(cr);
	cairo_translate(cr, box.x, box.y);
	cairo_scale(cr, scale, scale);
	for (guint n = 0; n < app.hits->len; n++) {
		Hit *hit = &g_array_index(app.hits, Hit, n);
		if (hit->page != i) continue;
		if ((int)n == app.hit) cairo_set_source_rgba(cr, 1, 0.55, 0, 0.5);
		else cairo_set_source_rgba(cr, 1, 0.85, 0, 0.35);
		cairo_rectangle(cr, hit->where.x1 - 1, hit->where.y1 - 1, hit->where.x2 - hit->where.x1 + 2, hit->where.y2 - hit->where.y1 + 2);
		cairo_fill(cr);
	}
	if (app.text_page == i) {
		PopplerPage *page = poppler_document_get_page(app.document, i);
		cairo_region_t *region = page ? poppler_page_get_selected_region(page, 4, app.text_style, &app.text) : NULL;
		if (region) {
			ink(cr, BLUE, 0.32);
			for (int n = 0; n < cairo_region_num_rectangles(region); n++) {
				cairo_rectangle_int_t part;
				cairo_region_get_rectangle(region, n, &part);
				cairo_rectangle(cr, part.x / 4.0, part.y / 4.0, part.width / 4.0, part.height / 4.0);
			}
			cairo_fill(cr);
			cairo_region_destroy(region);
		}
		if (page) g_object_unref(page);
	}
	pen(cr);
	draw_strokes(cr, i);
	cairo_restore(cr);
}

static void draw_pill(cairo_t *cr, const char *words, double x, double y)
{
	PangoLayout *layout = pango_cairo_create_layout(cr);
	PangoFontDescription *font = pango_font_description_from_string(FONT);
	int w, h;
	pango_font_description_set_absolute_size(font, 12.0 * PANGO_SCALE);
	pango_layout_set_font_description(layout, font);
	pango_layout_set_text(layout, words, -1);
	pango_layout_get_pixel_size(layout, &w, &h);
	Box box = { x - w / 2.0 - 16, y - 16, w + 32, 32 };
	ink(cr, look.panel, 0.97);
	round_path(cr, box, 16);
	cairo_fill_preserve(cr);
	ink(cr, look.text, 0.14);
	cairo_set_line_width(cr, 1);
	cairo_stroke(cr);
	ink(cr, look.text, 1);
	cairo_move_to(cr, x - w / 2.0, y - h / 2.0);
	pango_cairo_show_layout(cr, layout);
	cairo_new_path(cr);
	pango_font_description_free(font);
	g_object_unref(layout);
}

static void draw_side(cairo_t *cr, GArray *wants)
{
	double h = high();
	cairo_save(cr);
	cairo_rectangle(cr, 0, 0, SIDE, h);
	cairo_clip(cr);
	int first = MAX(0, (int)floor((app.side - THUMB_TOP - 40) / THUMB_STEP));
	for (int i = first; i < app.count; i++) {
		Box box = thumb_box(i);
		if (box.y > h) break;
		Want next = { i, (int)round(118 * MIN(1, 161.0 / 118 * app.pages[i].width / app.pages[i].height) * K) };
		g_array_append_val(wants, next);
		gboolean lifted = app.doing == DRAG && app.chosen[i];
		if (lifted) cairo_push_group(cr);
		paint_page(cr, i, box, 16);
		if (lifted) {
			cairo_pop_group_to_source(cr);
			cairo_paint_with_alpha(cr, 0.3);
		}
		round_path(cr, box, 16);
		if (app.chosen[i] && !lifted) {
			ink(cr, BLUE, 1);
			cairo_set_line_width(cr, 3);
		} else {
			ink(cr, look.text, 0.16);
			cairo_set_line_width(cr, 1);
		}
		cairo_stroke(cr);
		double near = CLAMP(1 - fabs(i - app.near_current) * 2, 0, 1);
		if (near > 0) {
			char number[16];
			g_snprintf(number, sizeof number, "%d", i + 1);
			double w = MAX(32, 14 + 9.0 * strlen(number));
			Box badge = { 101 - w / 2, box.y + box.h + 8, w, 40 };
			ink(cr, BLUE, near);
			round_path(cr, badge, 6);
			cairo_fill(cr);
			cairo_set_source_rgba(cr, 1, 1, 1, near);
			text(cr, number, 101, badge.y + 20, 14, 80, CENTRE);
		}
	}
	if (app.doing == DRAG && app.x < SIDE + BAR) {
		double y = THUMB_TOP + app.drop_at * THUMB_STEP - app.side - 12 + app.part * 8;
		ink(cr, BLUE, 1);
		round_path(cr, (Box) { 36, y - 1.5, 130, 3 }, 1.5);
		cairo_fill(cr);
	}
	cairo_restore(cr);
}

static void draw_drag(cairo_t *cr)
{
	int many = chosen_count(), shown = 0;
	gboolean apart = app.x >= SIDE + BAR;
	for (int i = app.count - 1; i >= 0 && shown < 3; i--) {
		if (!app.chosen[i]) continue;
		int left = MIN(many, 3) - 1 - shown++;
		double scale = MIN(78 / app.pages[i].width, 106 / app.pages[i].height);
		Box box = { app.x - 34 + left * 7, app.y - 44 + left * 7, app.pages[i].width * scale, app.pages[i].height * scale };
		paint_page(cr, i, box, 9);
		ink(cr, BLUE, 1);
		cairo_set_line_width(cr, 1.5);
		round_path(cr, box, 9);
		cairo_stroke(cr);
	}
	if (many > 1) {
		char number[16];
		g_snprintf(number, sizeof number, "%d", many);
		ink(cr, BLUE, 1);
		round_path(cr, (Box) { app.x - 46, app.y - 56, 24, 24 }, 12);
		cairo_fill(cr);
		cairo_set_source_rgb(cr, 1, 1, 1);
		text(cr, number, app.x - 34, app.y - 44, 12, 24, CENTRE);
	}
	char *words = apart ? many == 1 ? g_strdup("Let go to make a new PDF of this page")
		: g_strdup_printf("Let go to make a new PDF of these %d pages", many)
		: g_strdup(many == 1 ? "Let go to move this page here" : "Let go to move these pages here");
	draw_pill(cr, words, (SIDE + BAR + wide()) / 2, high() - 34);
	g_free(words);
}

static void draw_share(cairo_t *cr)
{
	int many = chosen_count();
	char pages[64];
	g_snprintf(pages, sizeof pages, many > 1 ? "These %d pages as a new PDF" : "This page as a new PDF", many);
	const char *names[ROWS] = { "Find text", "Save a copy", "This page as a picture", pages, "Copy all the text" };
	ink(cr, look.panel, 0.98);
	round_path(cr, share_box(), 14);
	cairo_fill_preserve(cr);
	ink(cr, look.text, 0.14);
	cairo_set_line_width(cr, 1);
	cairo_stroke(cr);
	for (int i = 0; i < ROWS; i++) {
		Box row = row_box(i);
		if (app.over_row == i) {
			ink(cr, BLUE, 1);
			round_path(cr, row, 9);
			cairo_fill(cr);
			cairo_set_source_rgb(cr, 1, 1, 1);
		} else ink(cr, look.text, 1);
		text(cr, names[i], row.x + 10, row.y + 6, 12, row.w - 20, LEFT);
	}
}

static void draw_nothing(cairo_t *cr)
{
	double x = wide() / 2, y = high() / 2;
	ink(cr, look.text, 1);
	if (app.trouble) {
		text(cr, app.name ? app.name : "PDF Viewer", x, y - 40, 17, wide() - 80, CENTRE);
		ink(cr, look.soft, 1);
		text(cr, app.trouble, x, y - 14, 13, wide() - 60, CENTRE);
		return;
	}
	text(cr, "Open a PDF", x, y - 96, 20, 400, CENTRE);
	ink(cr, look.soft, 1);
	text(cr, app.recent && app.recent->len ? "The newest ones in your folders. Any other opens from Files."
		: "Double-click one in Files. Your folders have none yet.", x, y - 68, 12, wide() - 40, CENTRE);
	for (guint i = 0; app.recent && i < app.recent->len; i++) {
		Box row = recent_box(i);
		ink(cr, app.over_recent == (int)i ? BLUE : look.over, 1);
		round_path(cr, row, 10);
		cairo_fill(cr);
		if (app.over_recent == (int)i) cairo_set_source_rgb(cr, 1, 1, 1);
		else ink(cr, look.text, 1);
		char *name = g_path_get_basename(g_ptr_array_index(app.recent, i));
		text(cr, name, row.x + 14, row.y + 7, 12.5, row.w - 28, LEFT);
		g_free(name);
	}
}

static gboolean draw(GtkWidget *widget, cairo_t *cr, gpointer unused)
{
	(void)widget; (void)unused;
	double w = wide(), h = high();
	cairo_get_matrix(cr, &screen);
	cairo_scale(cr, K, K);
	ink(cr, look.window, 1);
	cairo_paint(cr);
	if (!app.document) { draw_nothing(cr); return TRUE; }

	GArray *wants = g_array_new(FALSE, FALSE, sizeof(Want));
	cairo_save(cr);
	cairo_rectangle(cr, SIDE + BAR, 0, w - SIDE - BAR, h);
	cairo_clip(cr);
	int first = page_at(0), last = first;
	for (int i = first; i < app.count; i++) {
		Box box = page_box(i);
		if (box.y > h) break;
		last = i;
		Want next = { i, MAX(1, (int)round(box.w * K)) };
		g_array_append_val(wants, next);
		paint_page(cr, i, box, 0);
		draw_marks(cr, i, box);
	}
	ink(cr, look.window, 1);
	cairo_rectangle(cr, SIDE + BAR, 0, w, TOP);
	cairo_fill(cr);
	cairo_restore(cr);
	draw_side(cr, wants);
	for (int i = last + 1; i <= last + 2 && i < app.count; i++) {
		Want next = { i, MAX(1, (int)round(page_wide() * K)) };
		g_array_append_val(wants, next);
	}
	if (first > 0) {
		Want next = { first - 1, MAX(1, (int)round(page_wide() * K)) };
		g_array_append_val(wants, next);
	}
	/* While the zoom moves, the pictures there are get stretched. */
	if (app.zoom == app.zoom_to) want(wants);
	g_array_free(wants, TRUE);

	/* The bar and the tab with the name, in one piece. */
	ink(cr, look.bar, 1);
	cairo_move_to(cr, SIDE, 0);
	cairo_line_to(cr, TAB_RIGHT, 0);
	cairo_line_to(cr, TAB_RIGHT, TAB_HIGH - 18);
	cairo_arc(cr, TAB_RIGHT - 18, TAB_HIGH - 18, 18, 0, G_PI / 2);
	cairo_line_to(cr, SIDE + BAR, TAB_HIGH);
	cairo_line_to(cr, SIDE + BAR, h);
	cairo_line_to(cr, SIDE, h);
	cairo_close_path(cr);
	cairo_fill(cr);
	ink(cr, look.text, 1);
	text(cr, app.name, 232, 5, 15, TAB_RIGHT - 232 - 10, LEFT);
	char where[64];
	g_snprintf(where, sizeof where, "%d of %d page%s", app.current + 1, app.count, app.count == 1 ? "" : "s");
	ink(cr, look.soft, 1);
	text(cr, where, 232, 25, 10, TAB_RIGHT - 232 - 10, LEFT);
	for (int i = 0; i < TOOLS; i++) draw_tool(cr, i);

	if (scroll_most() > 0) {
		Box box = scroll_box();
		cairo_save(cr);
		cairo_rectangle(cr, box.x, 0, 18, h);
		cairo_clip(cr);
		ink(cr, look.thumb, app.doing == BAR_DRAG || inside(box, app.x, app.y) ? 1 : 0.85);
		box.w += 9; /* its right side is cut off by the window, as designed */
		round_path(cr, box, 9);
		cairo_fill(cr);
		cairo_restore(cr);
	}
	if (app.signing) {
		static const char *const names[3] = { "Cancel", "Undo", "Save" };
		for (int i = 0; i < 3; i++) {
			Box box = ink_box(i);
			gboolean on = inside(box, app.x, app.y);
			ink(cr, i == 2 ? BLUE : on ? look.over : look.panel, 1);
			round_path(cr, box, 15);
			cairo_fill_preserve(cr);
			ink(cr, look.text, 0.14);
			cairo_set_line_width(cr, 1);
			cairo_stroke(cr);
			if (i == 2) cairo_set_source_rgba(cr, 1, 1, 1, app.strokes->len ? 1 : 0.6);
			else ink(cr, look.text, 1);
			text(cr, names[i], box.x + box.w / 2, box.y + box.h / 2, 12.5, box.w, CENTRE);
		}
	}
	if (app.sharing) draw_share(cr);
	if (app.doing == DRAG) draw_drag(cr);
	else if (app.message) draw_pill(cr, app.message, (SIDE + BAR + w) / 2, h - (app.signing ? 72 : 34));
	return TRUE;
}

/* ------------------------------------------------ movement */

/* Moves `value` towards `to`; TRUE while it is on its way. */
static gboolean ease(double *value, double to, double seconds, double speed)
{
	if (*value == to) return FALSE;
	*value += (to - *value) * (1 - exp(-seconds * speed));
	if (fabs(*value - to) < 0.002 * MAX(1, fabs(to) / 100)) *value = to;
	return TRUE;
}

static gboolean step(GtkWidget *widget, GdkFrameClock *clock, gpointer unused)
{
	(void)unused;
	gint64 now = gdk_frame_clock_get_frame_time(clock);
	double seconds = app.frame ? MIN(0.05, (now - app.frame) / 1e6) : 1 / 60.0;
	gboolean moving = FALSE;
	app.frame = now;
	if (app.doing == DRAG && app.x < SIDE + BAR) {
		double push = app.y < 50 ? app.y - 50 : app.y > high() - 50 ? app.y - high() + 50 : 0;
		if (push != 0) {
			app.side_to = CLAMP(app.side_to + push * 12 * seconds, 0, side_most());
			app.drop_at = CLAMP((int)floor((app.y + app.side - THUMB_TOP + 60) / THUMB_STEP + 0.35), 0, app.count);
			moving = TRUE;
		}
	}
	if (app.zoom != app.zoom_to) {
		/* The spot under the pointer stays where it is. */
		int page = page_at(app.anchor_y);
		Box was = page_box(page);
		double fx = (app.anchor_x - was.x) / was.w, fy = (app.anchor_y - was.y) / was.h;
		ease(&app.zoom, app.zoom_to, seconds, 16);
		lay_out();
		Box is = page_box(page);
		app.scroll += is.y + fy * is.h - app.anchor_y;
		app.across += is.x + fx * is.w - app.anchor_x;
		app.scroll = CLAMP(app.scroll, 0, scroll_most());
		app.across = CLAMP(app.across, -across_most(), across_most());
		app.scroll_to = app.scroll;
		app.across_to = app.across;
		moving = TRUE;
	}
	moving |= ease(&app.scroll, app.scroll_to, seconds, 18);
	moving |= ease(&app.side, app.side_to, seconds, 18);
	moving |= ease(&app.across, app.across_to, seconds, 18);
	moving |= ease(&app.near_current, app.current, seconds, 14);
	moving |= ease(&app.part, app.doing == DRAG && app.x < SIDE + BAR, seconds, 16);
	if (app.document) {
		int middle = app.scroll >= scroll_most() - 1 && scroll_most() > 0 && app.scroll_to >= scroll_most() - 1
			? page_at(high() - 40) : page_at(TOP + (high() - TOP) * 0.4);
		if (middle != app.current) {
			app.current = middle;
			moving = TRUE;
			if (app.doing != DRAG && app.doing != THUMB) {
				double top = middle * THUMB_STEP;
				if (top < app.side_to) app.side_to = top;
				if (top + THUMB_STEP + THUMB_TOP > app.side_to + high()) app.side_to = top + THUMB_STEP + THUMB_TOP - high();
				keep_in();
			}
		}
	}
	if (app.message && now > app.message_until) {
		g_clear_pointer(&app.message, g_free);
		moving = TRUE;
	}
	gtk_widget_queue_draw(widget);
	if (moving || app.message) return G_SOURCE_CONTINUE;
	app.tick = 0;
	app.frame = 0;
	return G_SOURCE_REMOVE;
}

static void move(void)
{
	if (!app.tick) app.tick = gtk_widget_add_tick_callback(app.area, step, NULL, NULL);
	gtk_widget_queue_draw(app.area);
}

static void say(const char *format, ...)
{
	va_list values;
	va_start(values, format);
	g_free(app.message);
	app.message = g_strdup_vprintf(format, values);
	va_end(values);
	app.message_until = g_get_monotonic_time() + 5 * G_USEC_PER_SEC;
	move();
}

static void go_to(int page)
{
	page = CLAMP(page, 0, app.count - 1);
	app.scroll_to = app.pages[page].top;
	keep_in();
	move();
}

static void zoom_by(double factor, double x, double y)
{
	app.anchor_x = x;
	app.anchor_y = y;
	app.zoom_to = CLAMP(app.zoom_to * factor, ZOOM_LEAST, ZOOM_MOST);
	if (fabs(app.zoom_to - 1) < 0.04) app.zoom_to = 1;
	move();
}

/* ------------------------------------------------ changes to files */

/* What was written on one page, and the part of that page that is seen. */
typedef struct { int page; PopplerRectangle seen; GPtrArray *lines; } Written;

typedef struct {
	enum { JOB_ORDER, JOB_PAGES, JOB_SIGN, JOB_BACK, JOB_COPY } kind;
	char *path, *pages;
	GArray *written;
	char *target, *trouble;
	GBytes *bytes;
	GStatBuf seen;
	int many;
} Job;

static void job_free(gpointer data)
{
	Job *job = data;
	for (guint i = 0; job->written && i < job->written->len; i++)
		g_ptr_array_unref(g_array_index(job->written, Written, i).lines);
	if (job->written) g_array_unref(job->written);
	g_free(job->path); g_free(job->pages);
	g_free(job->target); g_free(job->trouble);
	if (job->bytes) g_bytes_unref(job->bytes);
	g_free(job);
}

static gboolean same_file(const GStatBuf *a, const GStatBuf *b)
{
	return a->st_size == b->st_size && a->st_mtime == b->st_mtime;
}

/* qpdf's answer 3 means that it worked and had something to remark. */
static gboolean qpdf(const char *const *words)
{
	int status = 0;
	GError *error = NULL;
	if (!g_spawn_sync(NULL, (char **)words, NULL, G_SPAWN_SEARCH_PATH | G_SPAWN_STDOUT_TO_DEV_NULL | G_SPAWN_STDERR_TO_DEV_NULL,
			NULL, NULL, NULL, NULL, &status, &error)) {
		g_clear_error(&error);
		return FALSE;
	}
	return WIFEXITED(status) && (WEXITSTATUS(status) == 0 || WEXITSTATUS(status) == 3);
}

static gboolean write_all(const char *path, GBytes *bytes)
{
	gsize size, done = 0;
	const char *data = g_bytes_get_data(bytes, &size);
	int file = g_open(path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0644);
	if (file < 0) return FALSE;
	while (done < size) {
		ssize_t wrote = write(file, data + done, MIN(size - done, 1u << 20));
		if (wrote < 0 && errno == EINTR) continue;
		if (wrote <= 0) break;
		done += wrote;
	}
	gboolean good = done == size && fsync(file) == 0;
	return close(file) == 0 && good;
}

static gboolean settled(const char *path)
{
	int file = g_open(path, O_RDWR | O_NOFOLLOW | O_CLOEXEC, 0);
	if (file < 0) return FALSE;
	gboolean good = fsync(file) == 0;
	return close(file) == 0 && good;
}

/* NAME (ADDED).pdf beside the file, with a number when that is taken. */
static char *free_name(const char *folder, const char *path, const char *added, const char *ending)
{
	char *name = g_path_get_basename(path);
	char *dot = strrchr(name, '.');
	if (dot && dot != name) *dot = 0;
	char *found = NULL;
	for (int i = 1; !found && i < 1000; i++) {
		char *number = i > 1 ? g_strdup_printf(" %d", i) : g_strdup("");
		char *full = g_strdup_printf("%s/%s%s%s%s%s", folder, name, added[0] ? " " : "", added, number, ending);
		if (!g_file_test(full, G_FILE_TEST_EXISTS)) found = g_steal_pointer(&full);
		g_free(full);
		g_free(number);
	}
	g_free(name);
	return found;
}

/* Numbers as PDF wants them, whatever the language: 12.345 */
static void put(GString *text, double value)
{
	char number[G_ASCII_DTOSTR_BUF_SIZE];
	g_string_append(text, g_ascii_formatd(number, sizeof number, "%.3f", value));
	g_string_append_c(text, ' ');
}

/* How far the page is turned; it may say so itself or leave it to the groups
 * of pages above it. */
static int page_turn(qpdf_data pdf, qpdf_oh page)
{
	for (int up = 0; up < 64 && qpdf_oh_is_dictionary(pdf, page); up++) {
		qpdf_oh turn = qpdf_oh_get_key(pdf, page, "/Rotate");
		if (qpdf_oh_is_integer(pdf, turn)) return (qpdf_oh_get_int_value_as_int(pdf, turn) % 360 + 360) % 360;
		page = qpdf_oh_get_key(pdf, page, "/Parent");
	}
	return 0;
}

/* From where the pen was seen (from the top left) to the page's own
 * measure (from the bottom left, before any turn). */
static gboolean to_page(cairo_matrix_t *way, PopplerRectangle seen, int turn)
{
	switch (turn) {
	case 0: cairo_matrix_init(way, 1, 0, 0, -1, seen.x1, seen.y2); return TRUE;
	case 90: cairo_matrix_init(way, 0, 1, 1, 0, seen.x1, seen.y1); return TRUE;
	case 180: cairo_matrix_init(way, -1, 0, 0, 1, seen.x2, seen.y1); return TRUE;
	case 270: cairo_matrix_init(way, 0, -1, -1, 0, seen.x2, seen.y2); return TRUE;
	default: return FALSE;
	}
}

/* Adds one page's writing as an ink note on top of it: what the page itself
 * holds stays as it is. */
static gboolean ink_page(qpdf_data pdf, const Written *written)
{
	if (written->page >= qpdf_get_num_pages(pdf)) return FALSE;
	qpdf_oh page = qpdf_get_page_n(pdf, written->page);
	cairo_matrix_t way;
	if (!qpdf_oh_is_dictionary(pdf, page) || !to_page(&way, written->seen, page_turn(pdf, page))) return FALSE;

	GString *look = g_string_new("1 J 1 j "), *points = g_string_new("[ ");
	put(look, PEN); g_string_append(look, "w ");
	put(look, PEN_RED); put(look, PEN_GREEN); put(look, PEN_BLUE);
	g_string_append(look, "RG\n");
	double left = G_MAXDOUBLE, low = G_MAXDOUBLE, right = -G_MAXDOUBLE, high = -G_MAXDOUBLE;
	cairo_surface_t *surface = cairo_recording_surface_create(CAIRO_CONTENT_ALPHA, NULL);
	cairo_t *cr = cairo_create(surface);
	gboolean good = TRUE;
	for (guint i = 0; i < written->lines->len; i++) {
		const GArray *line = g_ptr_array_index(written->lines, i);
		g_string_append(points, "[ ");
		for (guint n = 0; n < line->len; n++) {
			Point at = g_array_index(line, Point, n);
			cairo_matrix_transform_point(&way, &at.x, &at.y);
			put(points, at.x); put(points, at.y);
			left = MIN(left, at.x); right = MAX(right, at.x);
			low = MIN(low, at.y); high = MAX(high, at.y);
		}
		g_string_append(points, "] ");
		cairo_new_path(cr);
		cairo_set_matrix(cr, &way);
		trace(cr, line);
		cairo_identity_matrix(cr);
		cairo_path_t *path = cairo_copy_path(cr);
		good = good && path->status == CAIRO_STATUS_SUCCESS;
		for (int n = 0; good && n < path->num_data; n += path->data[n].header.length) {
			const cairo_path_data_t *part = &path->data[n];
			static const char *const words[] = { "m\n", "l\n", "c\n", "h\n" };
			for (int k = 1; k < part->header.length; k++) { put(look, part[k].point.x); put(look, part[k].point.y); }
			g_string_append(look, words[part->header.type]);
		}
		cairo_path_destroy(path);
		g_string_append(look, "S\n");
	}
	cairo_destroy(cr);
	cairo_surface_destroy(surface);
	g_string_append(points, "]");

	if (good) {
		GString *box = g_string_new("[ "), *note = g_string_new("<< /Type /Annot /Subtype /Ink /F 4 /Rect ");
		put(box, left - PEN); put(box, low - PEN); put(box, right + PEN); put(box, high + PEN);
		g_string_append(box, "]");
		g_string_append_printf(note, "%s /InkList %s /C [ ", box->str, points->str);
		put(note, PEN_RED); put(note, PEN_GREEN); put(note, PEN_BLUE);
		g_string_append(note, "] /BS << /W "); put(note, PEN);
		g_string_append(note, ">> /AP << >> >>");

		qpdf_oh form = qpdf_oh_new_stream(pdf), about = qpdf_oh_get_dict(pdf, form);
		qpdf_oh_replace_stream_data(pdf, form, (const unsigned char *)look->str, look->len, qpdf_oh_new_null(pdf), qpdf_oh_new_null(pdf));
		qpdf_oh_replace_key(pdf, about, "/Type", qpdf_oh_new_name(pdf, "/XObject"));
		qpdf_oh_replace_key(pdf, about, "/Subtype", qpdf_oh_new_name(pdf, "/Form"));
		qpdf_oh_replace_key(pdf, about, "/BBox", qpdf_oh_parse(pdf, box->str));
		qpdf_oh_replace_key(pdf, about, "/Resources", qpdf_oh_new_dictionary(pdf));
		qpdf_oh ink = qpdf_oh_parse(pdf, note->str);
		qpdf_oh_replace_key(pdf, qpdf_oh_get_key(pdf, ink, "/AP"), "/N", form);

		/* A list of its own, as pages may share one. */
		qpdf_oh notes = qpdf_oh_new_array(pdf), before = qpdf_oh_get_key(pdf, page, "/Annots");
		int many = qpdf_oh_is_array(pdf, before) ? qpdf_oh_get_array_n_items(pdf, before) : 0;
		for (int i = 0; i < many; i++) qpdf_oh_append_item(pdf, notes, qpdf_oh_get_array_item(pdf, before, i));
		qpdf_oh_append_item(pdf, notes, qpdf_make_indirect_object(pdf, ink));
		qpdf_oh_replace_key(pdf, page, "/Annots", notes);
		g_string_free(box, TRUE);
		g_string_free(note, TRUE);
	}
	g_string_free(look, TRUE);
	g_string_free(points, TRUE);
	return good && !qpdf_has_error(pdf);
}

static gboolean write_ink(const Job *job, const char *fresh)
{
	qpdf_data pdf = qpdf_init();
	qpdf_silence_errors(pdf);
	qpdf_set_suppress_warnings(pdf, QPDF_TRUE);
	gboolean good = !(qpdf_read(pdf, job->path, NULL) & QPDF_ERRORS);
	for (guint i = 0; good && i < job->written->len; i++) good = ink_page(pdf, &g_array_index(job->written, Written, i));
	good = good && !(qpdf_init_write(pdf, fresh) & QPDF_ERRORS) && !(qpdf_write(pdf) & QPDF_ERRORS);
	qpdf_cleanup(&pdf);
	return good;
}

/* The new file is written beside the old one and checked before it takes the
 * old one's place. */
static void work(GTask *task, gpointer source, gpointer data, GCancellable *cancel)
{
	Job *job = data;
	(void)source; (void)cancel;
	char *folder = g_path_get_dirname(job->target ? job->target : job->path);
	char *fresh = g_strdup_printf("%s/.aeros-pdf-%08x%08x.pdf", folder, g_random_int(), g_random_int());
	gboolean replaces = job->kind == JOB_ORDER || job->kind == JOB_SIGN || job->kind == JOB_BACK;
	GStatBuf now;
	gboolean made = FALSE;
	if (replaces && (g_stat(job->path, &now) != 0 || !same_file(&now, &job->seen))) {
		job->trouble = g_strdup("Another app changed this file. Open it again, then try once more.");
		goto done;
	}
	switch (job->kind) {
	case JOB_ORDER:
	case JOB_PAGES:
		made = qpdf((const char *const[]) { "qpdf", job->path, "--pages", ".", job->pages, "--", fresh, NULL });
		break;
	case JOB_SIGN:
		made = write_ink(job, fresh);
		break;
	default:
		made = write_all(fresh, job->bytes);
	}
	if (made && (job->kind == JOB_BACK || job->kind == JOB_COPY)) {
		char *read = NULL;
		gsize size = 0;
		made = g_file_get_contents(fresh, &read, &size, NULL) && size == g_bytes_get_size(job->bytes)
			&& memcmp(read, g_bytes_get_data(job->bytes, NULL), size) == 0;
		g_free(read);
	} else if (made) made = qpdf((const char *const[]) { "qpdf", "--check", fresh, NULL }) && settled(fresh);
	if (!made) job->trouble = g_strdup("That didn't work, so nothing was changed.");
	else if (g_rename(fresh, replaces ? job->path : job->target) != 0)
		job->trouble = g_strdup("This folder can't be written to, so nothing was changed.");
done:
	if (job->trouble) g_unlink(fresh);
	g_free(fresh);
	g_free(folder);
	g_task_return_boolean(task, !job->trouble);
}

static void worked(GObject *source, GAsyncResult *result, gpointer unused)
{
	(void)source; (void)unused;
	Job *job = g_task_get_task_data(G_TASK(result));
	gboolean good = g_task_propagate_boolean(G_TASK(result), NULL);
	app.busy = FALSE;
	if (!good) { say("%s", job->trouble); return; }
	if (job->kind == JOB_PAGES || job->kind == JOB_COPY) {
		char *name = g_path_get_basename(job->target);
		say("Made \"%s\"", name);
		g_free(name);
		return;
	}
	GBytes *before = g_bytes_ref(app.bytes);
	char *path = g_strdup(app.path);
	double scroll = app.scroll_to, side = app.side_to, zoom = app.zoom;
	if (job->kind == JOB_SIGN) app.signing = FALSE;
	if (open_file(path)) {
		app.scroll = app.scroll_to = scroll;
		app.side = app.side_to = side;
		app.zoom = app.zoom_to = zoom;
		lay_out();
		keep_in();
		app.scroll = app.scroll_to;
		app.side = app.side_to;
		app.near_current = app.current = page_at(TOP + (high() - TOP) * 0.4);
		if (job->kind != JOB_BACK) app.before = g_bytes_ref(before);
		say(job->kind == JOB_ORDER ? "The new order is saved. Ctrl+Z puts it back."
			: job->kind == JOB_SIGN ? "Your writing is saved in the PDF. Ctrl+Z takes it out." : "It is as it was before.");
	}
	g_bytes_unref(before);
	g_free(path);
}

static void start(Job *job)
{
	job->path = g_strdup(app.path);
	job->seen = app.seen;
	app.busy = TRUE;
	GTask *task = g_task_new(NULL, NULL, worked, NULL);
	g_task_set_task_data(task, job, job_free);
	g_task_run_in_thread(task, work);
	g_object_unref(task);
}

static gboolean may_change(void)
{
	if (app.busy) { say("Still working on the last change."); return FALSE; }
	if (app.password) { say("This PDF has a password: it can be read here, not changed."); return FALSE; }
	return TRUE;
}

/* 1-based page numbers as qpdf and people write them: 1-3,7. */
static char *page_list(const int *pages, int many, const char *between)
{
	GString *list = g_string_new(NULL);
	for (int i = 0; i < many; i++) {
		int last = i;
		while (last + 1 < many && pages[last + 1] == pages[last] + 1) last++;
		if (list->len) g_string_append(list, between);
		if (last > i) g_string_append_printf(list, "%d-%d", pages[i] + 1, pages[last] + 1);
		else g_string_append_printf(list, "%d", pages[i] + 1);
		i = last;
	}
	return g_string_free(list, FALSE);
}

static void reorder(int at)
{
	if (!may_change()) return;
	int *order = g_new(int, app.count), n = 0;
	gboolean changed = FALSE;
	for (int i = 0; i < at; i++) if (!app.chosen[i]) order[n++] = i;
	for (int i = 0; i < app.count; i++) if (app.chosen[i]) order[n++] = i;
	for (int i = at; i < app.count; i++) if (!app.chosen[i]) order[n++] = i;
	for (int i = 0; i < app.count; i++) changed |= order[i] != i;
	if (changed) {
		Job *job = g_new0(Job, 1);
		job->kind = JOB_ORDER;
		job->pages = page_list(order, app.count, ",");
		start(job);
	}
	g_free(order);
}

static char *folder_for(const char *kind)
{
	char *shared = g_build_filename("/run/aeros-home", kind, NULL);
	if (g_access(shared, W_OK) == 0) return shared;
	g_free(shared);
	return g_strdup(g_get_home_dir());
}

static void own_file(void)
{
	if (!may_change()) return;
	int *pages = g_new(int, app.count), many = 0;
	for (int i = 0; i < app.count; i++) if (app.chosen[i]) pages[many++] = i;
	if (many) {
		char *said = page_list(pages, many, ", "), *folder = g_path_get_dirname(app.path);
		if (strlen(said) > 40) { g_free(said); said = g_strdup_printf("%d pages", many); }
		else {
			char *named = g_strdup_printf("%s %s", many == 1 ? "page" : "pages", said);
			g_free(said);
			said = named;
		}
		char *added = g_strdup_printf("(%s)", said);
		Job *job = g_new0(Job, 1);
		job->kind = JOB_PAGES;
		job->pages = page_list(pages, many, ",");
		job->target = free_name(folder, app.path, added, ".pdf");
		g_free(added); g_free(said); g_free(folder);
		if (job->target) start(job); else job_free(job);
	}
	g_free(pages);
}

static void take_back(void)
{
	if (app.signing) {
		if (app.strokes->len) g_array_remove_index(app.strokes, app.strokes->len - 1);
		move();
		return;
	}
	if (!app.before || !may_change()) return;
	Job *job = g_new0(Job, 1);
	job->kind = JOB_BACK;
	job->bytes = g_bytes_ref(app.before);
	start(job);
}

static void save_ink(void)
{
	if (!app.strokes->len || !may_change()) return;
	Job *job = g_new0(Job, 1);
	job->kind = JOB_SIGN;
	job->written = g_array_new(FALSE, FALSE, sizeof(Written));
	for (int i = 0; i < app.count; i++) {
		Written page = { .page = i, .lines = g_ptr_array_new_with_free_func((GDestroyNotify)g_array_unref) };
		for (guint n = 0; n < app.strokes->len; n++) {
			const Stroke *line = &g_array_index(app.strokes, Stroke, n);
			if (line->page == i && line->points->len) g_ptr_array_add(page.lines, g_array_copy(line->points));
		}
		PopplerPage *seen = page.lines->len ? poppler_document_get_page(app.document, i) : NULL;
		if (!seen) { g_ptr_array_unref(page.lines); continue; }
		poppler_page_get_crop_box(seen, &page.seen);
		g_object_unref(seen);
		g_array_append_val(job->written, page);
	}
	start(job);
}

static void save_copy(void)
{
	char *folder = folder_for("Downloads");
	Job *job = g_new0(Job, 1);
	job->kind = JOB_COPY;
	job->bytes = g_bytes_ref(app.bytes);
	job->target = free_name(folder, app.path, "copy", ".pdf");
	g_free(folder);
	if (app.busy || !job->target) { job_free(job); return; }
	start(job);
}

static void save_picture(void)
{
	char *folder = folder_for("Pictures"), added[32];
	g_snprintf(added, sizeof added, "(page %d)", app.current + 1);
	char *target = free_name(folder, app.path, added, ".png");
	int width = (int)CLAMP(app.pages[app.current].width * 200 / 72, 1, 6000);
	cairo_surface_t *picture = draw_page(app.document, app.current, width);
	if (picture && target && cairo_surface_write_to_png(picture, target) == CAIRO_STATUS_SUCCESS) {
		char *name = g_path_get_basename(target);
		say("Made \"%s\" in Pictures", name);
		g_free(name);
	} else {
		if (target) g_unlink(target);
		say("That picture couldn't be saved.");
	}
	if (picture) cairo_surface_destroy(picture);
	g_free(target);
	g_free(folder);
}

static void copy_text(const char *words)
{
	GtkClipboard *board = gtk_clipboard_get(GDK_SELECTION_CLIPBOARD);
	gtk_clipboard_set_text(board, words, -1);
	gtk_clipboard_store(board);
}

static void copy_all(void)
{
	GString *all = g_string_new(NULL);
	for (int i = 0; i < app.count && all->len < (4u << 20); i++) {
		PopplerPage *page = poppler_document_get_page(app.document, i);
		char *words = page ? poppler_page_get_text(page) : NULL;
		if (words && *words) g_string_append_printf(all, "%s\n", words);
		g_free(words);
		if (page) g_object_unref(page);
	}
	if (all->len) { copy_text(all->str); say("Copied the text of %d page%s", app.count, app.count == 1 ? "" : "s"); }
	else say("This PDF has pictures of its pages, no text.");
	g_string_free(all, TRUE);
}

/* ------------------------------------------------ search */

static void show_hit(void)
{
	if (app.hit < 0 || app.hit >= (int)app.hits->len) return;
	Hit *hit = &g_array_index(app.hits, Hit, app.hit);
	double y = FIRST + app.pages[hit->page].top + hit->where.y1 * unit(hit->page);
	if (y < app.scroll_to + TOP + 30 || y > app.scroll_to + high() - 90) app.scroll_to = y - high() * 0.4;
	keep_in();
	say("%d of %u", app.hit + 1, app.hits->len);
}

/* One page at a time, so a long document never holds the window up. */
static gboolean find_more(gpointer unused)
{
	(void)unused;
	const char *words = gtk_entry_get_text(GTK_ENTRY(app.entry));
	PopplerPage *page = poppler_document_get_page(app.document, app.find_page);
	GList *found = page ? poppler_page_find_text(page, words) : NULL;
	double tall = app.pages[app.find_page].height;
	for (GList *at = found; at; at = at->next) {
		PopplerRectangle *box = at->data;
		/* Poppler counts these from the page's bottom. */
		Hit hit = { app.find_page, { box->x1, tall - box->y2, box->x2, tall - box->y1 } };
		if (app.hits->len < 5000) g_array_append_val(app.hits, hit);
		poppler_rectangle_free(box);
	}
	g_list_free(found);
	if (page) g_object_unref(page);
	if (app.hit < 0 && app.hits->len) { app.hit = 0; show_hit(); }
	app.find_page = (app.find_page + 1) % app.count;
	gtk_widget_queue_draw(app.area);
	if (--app.find_left > 0) return G_SOURCE_CONTINUE;
	app.finder = 0;
	if (!app.hits->len) say("Not found");
	return G_SOURCE_REMOVE;
}

static void stop_finding(void)
{
	if (app.finder) g_source_remove(app.finder);
	app.finder = 0;
	g_array_set_size(app.hits, 0);
	app.hit = -1;
}

static void find(GtkEditable *entry, gpointer unused)
{
	(void)unused;
	if (app.asking != ASK_FIND || !app.document) return;
	stop_finding();
	if (*gtk_entry_get_text(GTK_ENTRY(entry))) {
		app.find_page = app.current;
		app.find_left = app.count;
		app.finder = g_idle_add(find_more, NULL);
	}
	gtk_widget_queue_draw(app.area);
}

static void ask(int what)
{
	app.asking = what;
	gtk_entry_set_text(GTK_ENTRY(app.entry), "");
	gtk_entry_set_visibility(GTK_ENTRY(app.entry), what != ASK_PASSWORD);
	gtk_entry_set_placeholder_text(GTK_ENTRY(app.entry), what == ASK_PASSWORD ? "Password" : "Find");
	gtk_widget_set_halign(app.entry, what == ASK_PASSWORD ? GTK_ALIGN_CENTER : GTK_ALIGN_END);
	gtk_widget_set_valign(app.entry, what == ASK_PASSWORD ? GTK_ALIGN_CENTER : GTK_ALIGN_START);
	gtk_widget_set_margin_end(app.entry, what == ASK_PASSWORD ? 0 : (int)(28 * K));
	gtk_widget_set_margin_top(app.entry, what == ASK_PASSWORD ? (int)(60 * K) : (int)(8 * K));
	gtk_widget_set_visible(app.entry, what != ASK_NOTHING);
	if (what == ASK_NOTHING) { stop_finding(); gtk_widget_grab_focus(app.area); }
	else gtk_widget_grab_focus(app.entry);
	gtk_widget_queue_draw(app.area);
}

/* ------------------------------------------------ opening */

static void show_document(PopplerDocument *document, const char *password)
{
	int count = poppler_document_get_n_pages(document);
	app.document = document;
	app.pages = g_new0(Page, count);
	app.chosen = g_new0(gboolean, count);
	app.count = count;
	for (int i = 0; i < count; i++) {
		PopplerPage *page = poppler_document_get_page(document, i);
		double w = 0, h = 0;
		if (page) { poppler_page_get_size(page, &w, &h); g_object_unref(page); }
		/* A page without a size still gets its place. */
		app.pages[i].width = w > 1 && w < 1e6 ? w : 595;
		app.pages[i].height = h > 1 && h < 1e6 ? h : 842;
	}
	app.last_chosen = 0;
	g_mutex_lock(&lock);
	if (worker_bytes) g_bytes_unref(worker_bytes);
	worker_bytes = g_bytes_ref(app.bytes);
	g_free(worker_password);
	worker_password = g_strdup(password);
	g_free(worker_path);
	worker_path = g_strdup(app.path);
	generation++;
	drop_kept();
	g_array_set_size(wanted, 0);
	g_mutex_unlock(&lock);
	lay_out();
	move();
}

static void close_document(void)
{
	stop_finding();
	app.text_page = -1;
	for (guint i = 0; i < app.strokes->len; i++) g_array_free(g_array_index(app.strokes, Stroke, i).points, TRUE);
	g_array_set_size(app.strokes, 0);
	g_clear_object(&app.document);
	g_clear_pointer(&app.pages, g_free);
	g_clear_pointer(&app.chosen, g_free);
	g_clear_pointer(&app.bytes, g_bytes_unref);
	g_clear_pointer(&app.before, g_bytes_unref);
	g_clear_pointer(&app.trouble, g_free);
	g_clear_pointer(&app.password, g_free);
	app.count = app.current = 0;
	app.near_current = app.scroll = app.scroll_to = app.side = app.side_to = app.across = app.across_to = 0;
	app.zoom = app.zoom_to = 1;
}

static void unlock_with(const char *password)
{
	GError *error = NULL;
	PopplerDocument *document = open_document(app.bytes, app.path, password, &error);
	if (document && poppler_document_get_n_pages(document) > 0) {
		if (app.asking == ASK_PASSWORD) ask(ASK_NOTHING);
		g_clear_pointer(&app.trouble, g_free);
		app.password = g_strdup(password);
		show_document(document, password);
	} else {
		g_free(app.trouble);
		if (g_error_matches(error, POPPLER_ERROR, POPPLER_ERROR_ENCRYPTED)) {
			app.trouble = g_strdup(password ? "That isn't the password. Try again." : "This PDF is locked. Type its password.");
			ask(ASK_PASSWORD);
		} else app.trouble = g_strdup("This file is damaged or isn't a PDF.");
		if (document) g_object_unref(document);
		gtk_widget_queue_draw(app.area);
	}
	g_clear_error(&error);
}

static gboolean open_file(const char *path)
{
	char *data = NULL, *whole = g_canonicalize_filename(path, NULL);
	gsize size = 0;
	close_document();
	g_free(app.path);
	g_free(app.name);
	app.path = whole;
	app.name = g_filename_display_basename(whole);
	gtk_window_set_title(GTK_WINDOW(app.window), app.name);
	if (g_stat(whole, &app.seen) != 0 || !S_ISREG(app.seen.st_mode)) app.trouble = g_strdup("This file isn't there any more.");
	else if ((guint64)app.seen.st_size > MOST_BYTES) app.trouble = g_strdup("This file is too big to open.");
	else if (!g_file_get_contents(whole, &data, &size, NULL)) app.trouble = g_strdup("This file can't be read.");
	if (app.trouble) { gtk_widget_queue_draw(app.area); return FALSE; }
	app.bytes = g_bytes_new_take(data, size);
	unlock_with(NULL);
	return app.document != NULL;
}

typedef struct { char *path; gint64 when; } Found;
static int newer(gconstpointer a, gconstpointer b)
{
	gint64 left = ((const Found *)a)->when, right = ((const Found *)b)->when;
	return left < right ? 1 : left > right ? -1 : 0;
}

static void find_recent(void)
{
	static const char *const places[] = { "Documents", "Downloads", "Desktop" };
	GArray *found = g_array_new(FALSE, FALSE, sizeof(Found));
	for (guint i = 0; i < G_N_ELEMENTS(places); i++) {
		char *folder = g_build_filename("/run/aeros-home", places[i], NULL);
		GDir *dir = g_dir_open(folder, 0, NULL);
		const char *name;
		while (dir && (name = g_dir_read_name(dir)) && found->len < 500) {
			gsize length = strlen(name);
			if (name[0] == '.' || length < 5 || g_ascii_strcasecmp(name + length - 4, ".pdf")) continue;
			GStatBuf about;
			Found one = { g_build_filename(folder, name, NULL), 0 };
			if (g_stat(one.path, &about) == 0) one.when = about.st_mtime;
			g_array_append_val(found, one);
		}
		if (dir) g_dir_close(dir);
		g_free(folder);
	}
	g_array_sort(found, newer);
	app.recent = g_ptr_array_new();
	for (guint i = 0; i < found->len; i++) {
		char *path = g_array_index(found, Found, i).path;
		if (i < 5) g_ptr_array_add(app.recent, path); else g_free(path);
	}
	g_array_free(found, TRUE);
}

/* ------------------------------------------------ pointer and keys */

/* The page under a spot, and the spot in that page's points. */
static int spot(double x, double y, Point *at)
{
	int page = page_at(y);
	Box box = page_box(page);
	double scale = unit(page);
	at->x = (x - box.x) / scale;
	at->y = (y - box.y) / scale;
	return inside(box, x, y) ? page : -1;
}

static gboolean follow_link(int number, Point at)
{
	PopplerPage *page = poppler_document_get_page(app.document, number);
	if (!page) return FALSE;
	double y = app.pages[number].height - at.y; /* links count from the bottom */
	GList *links = poppler_page_get_link_mapping(page);
	gboolean followed = FALSE;
	for (GList *item = links; item && !followed; item = item->next) {
		PopplerLinkMapping *link = item->data;
		if (at.x < link->area.x1 || at.x > link->area.x2 || y < link->area.y1 || y > link->area.y2) continue;
		if (link->action->type == POPPLER_ACTION_GOTO_DEST) {
			PopplerDest *dest = link->action->goto_dest.dest, *named = NULL;
			if (dest && dest->type == POPPLER_DEST_NAMED) dest = named = poppler_document_find_dest(app.document, dest->named_dest);
			if (dest && dest->page_num > 0) { go_to(dest->page_num - 1); followed = TRUE; }
			if (named) poppler_dest_free(named);
		} else if (link->action->type == POPPLER_ACTION_URI) {
			const char *address = link->action->uri.uri;
			if (address && (g_str_has_prefix(address, "https://") || g_str_has_prefix(address, "http://"))) {
				followed = g_spawn_async(NULL, (char *[]) { "aeros-firefox", (char *)address, NULL }, NULL,
					G_SPAWN_SEARCH_PATH | G_SPAWN_STDOUT_TO_DEV_NULL | G_SPAWN_STDERR_TO_DEV_NULL, NULL, NULL, NULL, NULL);
				if (followed) say("Opening %.60s", address);
			}
		}
	}
	poppler_page_free_link_mapping(links);
	g_object_unref(page);
	return followed;
}

static gboolean link_under(int number, Point at)
{
	PopplerPage *page = poppler_document_get_page(app.document, number);
	double y = app.pages[number].height - at.y;
	gboolean found = FALSE;
	if (!page) return FALSE;
	GList *links = poppler_page_get_link_mapping(page);
	for (GList *item = links; item; item = item->next) {
		PopplerRectangle *area = &((PopplerLinkMapping *)item->data)->area;
		found |= at.x >= area->x1 && at.x <= area->x2 && y >= area->y1 && y <= area->y2;
	}
	poppler_page_free_link_mapping(links);
	g_object_unref(page);
	return found;
}

static void use_tool(int tool)
{
	double x = (SIDE + BAR + wide()) / 2, y = (TOP + high()) / 2;
	if (tool != TOOL_SHARE) app.sharing = FALSE;
	switch (tool) {
	case TOOL_IN: zoom_by(1.25, x, y); break;
	case TOOL_OUT: zoom_by(0.8, x, y); break;
	case TOOL_SHARE: app.sharing = !app.sharing; app.over_row = -1; break;
	case TOOL_SIGN:
		if (!app.signing && !may_change()) break;
		app.signing = !app.signing;
		app.text_page = -1;
		if (app.signing) say("Write on the page, then Save.");
		else {
			for (guint i = 0; i < app.strokes->len; i++) g_array_free(g_array_index(app.strokes, Stroke, i).points, TRUE);
			g_array_set_size(app.strokes, 0);
		}
	}
	move();
}

static void use_row(int row)
{
	app.sharing = FALSE;
	switch (row) {
	case ROW_FIND: ask(ASK_FIND); break;
	case ROW_COPY: save_copy(); break;
	case ROW_PICTURE: save_picture(); break;
	case ROW_PAGES:
		if (!chosen_count()) app.chosen[app.current] = TRUE;
		own_file();
		break;
	case ROW_TEXT: copy_all(); break;
	}
	move();
}

/* Picks the word at `at`: its letters, or a run of other signs. Poppler's own
 * word selection takes everything that was drawn in one go. */
static gboolean pick_word(int number, Point at)
{
	PopplerPage *page = poppler_document_get_page(app.document, number);
	char *text = page ? poppler_page_get_text(page) : NULL;
	PopplerRectangle *boxes = NULL;
	guint count = 0;
	gboolean found = FALSE;
	glong length = 0;
	if (text && poppler_page_get_text_layout(page, &boxes, &count)) {
		gunichar *letters = g_utf8_to_ucs4_fast(text, -1, &length);
		length = MIN(length, (glong)count);
		/* The nearest letter, at most half a line away. */
		glong i = -1;
		double nearest = 1;
		for (glong k = 0; k < length; k++) {
			PopplerRectangle box = boxes[k];
			double line = MIN(box.x2 - box.x1, box.y2 - box.y1) + 1;
			double away = (MAX(0, MAX(box.x1 - at.x, at.x - box.x2)) + MAX(0, MAX(box.y1 - at.y, at.y - box.y2))) / line;
			if (away < nearest && !g_unichar_isspace(letters[k])) { nearest = away; i = k; }
		}
		if (i >= 0) {
			gboolean word = g_unichar_isalnum(letters[i]);
			glong from = i, to = i;
#define SAME(k) (!g_unichar_isspace(letters[k]) && !!g_unichar_isalnum(letters[k]) == word)
			while (from > 0 && SAME(from - 1)) from--;
			while (to + 1 < length && SAME(to + 1)) to++;
#undef SAME
			/* From just inside the first letter to just inside the last,
			 * whichever way the text runs. */
			PopplerRectangle a = boxes[from], b = boxes[to];
			double ax = (a.x1 + a.x2) / 2, ay = (a.y1 + a.y2) / 2, bx = (b.x1 + b.x2) / 2, by = (b.y1 + b.y2) / 2;
			double across = bx - ax, down = by - ay;
			gboolean flat = fabs(across) >= fabs(down);
			double way = flat ? (across < 0 ? -1 : 1) : (down < 0 ? -1 : 1);
			app.text = (PopplerRectangle) {
				flat ? ax - way * 0.45 * (a.x2 - a.x1) : ax, flat ? ay : ay - way * 0.45 * (a.y2 - a.y1),
				flat ? bx + way * 0.45 * (b.x2 - b.x1) : bx, flat ? by : by + way * 0.45 * (b.y2 - b.y1) };
			found = TRUE;
		}
		g_free(letters);
	}
	g_free(boxes);
	g_free(text);
	if (page) g_object_unref(page);
	return found;
}

static gboolean pressed(GtkWidget *widget, GdkEventButton *event, gpointer unused)
{
	(void)unused;
	double x = event->x / K, y = event->y / K;
	app.x = app.down_x = x;
	app.y = app.down_y = y;
	if (event->button != 1) return FALSE;
	if (app.asking != ASK_PASSWORD) gtk_widget_grab_focus(widget);
	if (!app.document) {
		for (guint i = 0; !app.trouble && app.recent && i < app.recent->len; i++)
			if (inside(recent_box(i), x, y)) {
				char *path = g_strdup(g_ptr_array_index(app.recent, i));
				open_file(path);
				g_free(path);
				return TRUE;
			}
		return TRUE;
	}
	if (app.sharing) {
		for (int i = 0; i < ROWS; i++) if (inside(row_box(i), x, y)) { use_row(i); return TRUE; }
		if (!inside(tool_box(TOOL_SHARE), x, y)) { app.sharing = FALSE; move(); return TRUE; }
	}
	for (int i = 0; i < TOOLS; i++)
		if (inside(tool_box(i), x, y)) { if (event->type == GDK_BUTTON_PRESS || i < TOOL_SHARE) use_tool(i); return TRUE; }
	if (app.signing)
		for (int i = 0; i < 3; i++)
			if (inside(ink_box(i), x, y)) {
				if (event->type != GDK_BUTTON_PRESS) return TRUE;
				if (i == 0) use_tool(TOOL_SIGN); else if (i == 1) take_back(); else save_ink();
				return TRUE;
			}
	Box bar = scroll_box();
	if (scroll_most() > 0 && x >= bar.x && y > TAB_HIGH - 10) {
		if (!inside(bar, x, y)) { app.scroll_to = (y - bar.h / 2 - 8) / (high() - bar.h - 16) * scroll_most(); keep_in(); }
		app.doing = BAR_DRAG;
		app.bar_from = y - (inside(bar, x, y) ? bar.y : y - bar.h / 2);
		move();
		return TRUE;
	}
	if (x < SIDE) {
		if (thumb_at(x, y) >= 0) app.doing = THUMB;
		else if (!(event->state & (GDK_CONTROL_MASK | GDK_SHIFT_MASK))) memset(app.chosen, 0, app.count * sizeof *app.chosen);
		move();
		return TRUE;
	}
	if (y < TOP || x < SIDE + BAR) return TRUE;
	Point at;
	int page = spot(x, y, &at);
	if (page < 0) { app.text_page = -1; move(); return TRUE; }
	if (app.signing) {
		Stroke line = { page, g_array_new(FALSE, FALSE, sizeof(Point)) };
		g_array_append_val(line.points, at);
		g_array_append_val(app.strokes, line);
		app.doing = SIGN;
		move();
		return TRUE;
	}
	if (event->type == GDK_BUTTON_PRESS && follow_link(page, at)) return TRUE;
	app.text_style = event->type == GDK_3BUTTON_PRESS ? POPPLER_SELECTION_LINE
		: event->type == GDK_2BUTTON_PRESS ? POPPLER_SELECTION_WORD : POPPLER_SELECTION_GLYPH;
	app.text_page = page;
	app.text = (PopplerRectangle) { at.x, at.y, at.x, at.y };
	app.doing = TEXT;
	if (event->type == GDK_2BUTTON_PRESS && pick_word(page, at)) {
		app.text_style = POPPLER_SELECTION_GLYPH;
		app.doing = IDLE;
	}
	move();
	return TRUE;
}

static void set_pointer(const char *name)
{
	static const char *was;
	if (was == name) return;
	was = name;
	GdkCursor *cursor = gdk_cursor_new_from_name(gtk_widget_get_display(app.area), name);
	gdk_window_set_cursor(gtk_widget_get_window(app.area), cursor);
	if (cursor) g_object_unref(cursor);
}

static gboolean moved(GtkWidget *widget, GdkEventMotion *event, gpointer unused)
{
	(void)widget; (void)unused;
	double x = app.x = event->x / K, y = app.y = event->y / K;
	Point at;
	if (!app.document) {
		int was = app.over_recent;
		app.over_recent = -1;
		for (guint i = 0; !app.trouble && app.recent && i < app.recent->len; i++) if (inside(recent_box(i), x, y)) app.over_recent = i;
		if (was != app.over_recent) gtk_widget_queue_draw(app.area);
		return TRUE;
	}
	switch (app.doing) {
	case THUMB:
		if (hypot(x - app.down_x, y - app.down_y) < 6) return TRUE;
		{
			int from = thumb_at(app.down_x, app.down_y);
			if (from >= 0 && !app.chosen[from]) {
				memset(app.chosen, 0, app.count * sizeof *app.chosen);
				app.chosen[from] = TRUE;
				app.last_chosen = from;
			}
		}
		app.doing = DRAG;
		app.part = 0;
		/* fall through */
	case DRAG:
		app.drop_at = CLAMP((int)floor((y + app.side - THUMB_TOP + 60) / THUMB_STEP + 0.35), 0, app.count);
		set_pointer("grabbing");
		move();
		return TRUE;
	case BAR_DRAG: {
		Box bar = scroll_box();
		app.scroll_to = (y - app.bar_from - 8) / MAX(1, high() - bar.h - 16) * scroll_most();
		keep_in();
		app.scroll = app.scroll_to;
		move();
		return TRUE;
	}
	case TEXT: {
		Box box = page_box(app.text_page);
		app.text.x2 = CLAMP((x - box.x) / unit(app.text_page), 0, app.pages[app.text_page].width);
		app.text.y2 = CLAMP((y - box.y) / unit(app.text_page), 0, app.pages[app.text_page].height);
		if (y > high() - 20) app.scroll_to += 24;
		if (y < TOP + 20) app.scroll_to -= 24;
		keep_in();
		move();
		return TRUE;
	}
	case SIGN: {
		Stroke *line = &g_array_index(app.strokes, Stroke, app.strokes->len - 1);
		Box box = page_box(line->page);
		at = (Point) { CLAMP((x - box.x) / unit(line->page), 0, app.pages[line->page].width), CLAMP((y - box.y) / unit(line->page), 0, app.pages[line->page].height) };
		if (line->points->len < 20000) g_array_append_val(line->points, at);
		move();
		return TRUE;
	}
	default: break;
	}
	int over = OVER_NOTHING, row = -1;
	for (int i = 0; i < TOOLS; i++) if (inside(tool_box(i), x, y)) over = i;
	if (app.sharing) for (int i = 0; i < ROWS; i++) if (inside(row_box(i), x, y)) row = i;
	if (over != app.over || row != app.over_row || app.signing || x > wide() - 40) gtk_widget_queue_draw(app.area);
	app.over = over;
	app.over_row = row;
	int page = x >= SIDE + BAR && x < wide() - 18 && y >= TOP && row < 0 ? spot(x, y, &at) : -1;
	set_pointer(page < 0 ? "default" : app.signing ? "crosshair" : link_under(page, at) ? "pointer" : "text");
	return TRUE;
}

static gboolean released(GtkWidget *widget, GdkEventButton *event, gpointer unused)
{
	(void)widget; (void)unused;
	int was = app.doing;
	if (event->button != 1 || !app.document) return FALSE;
	app.doing = IDLE;
	if (was == THUMB) {
		int page = thumb_at(app.down_x, app.down_y);
		if (page >= 0 && event->state & GDK_SHIFT_MASK) {
			memset(app.chosen, 0, app.count * sizeof *app.chosen);
			for (int i = MIN(page, app.last_chosen); i <= MAX(page, app.last_chosen); i++) app.chosen[i] = TRUE;
		} else if (page >= 0 && event->state & GDK_CONTROL_MASK) {
			app.chosen[page] = !app.chosen[page];
			app.last_chosen = page;
		} else if (page >= 0) {
			memset(app.chosen, 0, app.count * sizeof *app.chosen);
			app.chosen[page] = TRUE;
			app.last_chosen = page;
			go_to(page);
		}
	} else if (was == DRAG) {
		set_pointer("default");
		if (app.x < SIDE + BAR) reorder(app.drop_at);
		else if (inside((Box) { SIDE + BAR, 0, wide(), high() }, app.x, app.y)) own_file();
	} else if (was == TEXT && app.text.x1 == app.text.x2 && app.text.y1 == app.text.y2 && app.text_style == POPPLER_SELECTION_GLYPH)
		app.text_page = -1;
	move();
	return TRUE;
}

static gboolean left(GtkWidget *widget, GdkEventCrossing *event, gpointer unused)
{
	(void)widget; (void)event; (void)unused;
	if (app.doing == IDLE) { app.over = OVER_NOTHING; app.over_row = -1; app.x = app.y = -1; gtk_widget_queue_draw(app.area); }
	return FALSE;
}

static gboolean wheeled(GtkWidget *widget, GdkEventScroll *event, gpointer unused)
{
	(void)widget; (void)unused;
	double dx = 0, dy = 0, x = event->x / K, y = event->y / K;
	if (!app.document) return TRUE;
	switch (event->direction) {
	case GDK_SCROLL_UP: dy = -1; break;
	case GDK_SCROLL_DOWN: dy = 1; break;
	case GDK_SCROLL_LEFT: dx = -1; break;
	case GDK_SCROLL_RIGHT: dx = 1; break;
	default: dx = event->delta_x; dy = event->delta_y;
	}
	if (event->state & GDK_CONTROL_MASK) { zoom_by(pow(1.15, -dy), x, y); return TRUE; }
	if (event->state & GDK_SHIFT_MASK) { dx += dy; dy = 0; }
	if (x < SIDE) app.side_to += dy * 80;
	else { app.scroll_to += dy * 80; app.across_to += dx * 60; }
	keep_in();
	move();
	return TRUE;
}

static void copy_chosen_text(void)
{
	if (app.text_page < 0) return;
	PopplerPage *page = poppler_document_get_page(app.document, app.text_page);
	char *words = page ? poppler_page_get_selected_text(page, app.text_style, &app.text) : NULL;
	if (words && *words) { copy_text(words); say("Copied"); }
	g_free(words);
	if (page) g_object_unref(page);
}

static gboolean key(GtkWidget *widget, GdkEventKey *event, gpointer unused)
{
	(void)widget; (void)unused;
	gboolean control = event->state & GDK_CONTROL_MASK, shift = event->state & GDK_SHIFT_MASK;
	guint value = gdk_keyval_to_lower(event->keyval);
	double middle_x = (SIDE + BAR + wide()) / 2, middle_y = (TOP + high()) / 2;
	if (value == GDK_KEY_Escape) {
		if (app.asking == ASK_FIND) ask(ASK_NOTHING);
		else if (app.doing == DRAG) { app.doing = IDLE; set_pointer("default"); }
		else if (app.sharing) app.sharing = FALSE;
		else if (app.signing) use_tool(TOOL_SIGN);
		else if (app.document) { app.text_page = -1; memset(app.chosen, 0, app.count * sizeof *app.chosen); }
		move();
		return TRUE;
	}
	if (control && (value == GDK_KEY_q || value == GDK_KEY_w)) { gtk_window_close(GTK_WINDOW(app.window)); return TRUE; }
	if (gtk_widget_has_focus(app.entry)) {
		if (app.asking == ASK_FIND && (value == GDK_KEY_Return || value == GDK_KEY_KP_Enter) && app.hits->len) {
			app.hit = (app.hit + (shift ? (int)app.hits->len - 1 : 1)) % (int)app.hits->len;
			show_hit();
			return TRUE;
		}
		return FALSE;
	}
	if (!app.document) return FALSE;
	if (control) switch (value) {
	case GDK_KEY_f: ask(ASK_FIND); return TRUE;
	case GDK_KEY_c: copy_chosen_text(); return TRUE;
	case GDK_KEY_z: take_back(); return TRUE;
	case GDK_KEY_s: if (app.signing) save_ink(); else save_copy(); return TRUE;
	case GDK_KEY_a: for (int i = 0; i < app.count; i++) app.chosen[i] = TRUE; move(); return TRUE;
	case GDK_KEY_plus: case GDK_KEY_equal: case GDK_KEY_KP_Add: zoom_by(1.25, middle_x, middle_y); return TRUE;
	case GDK_KEY_minus: case GDK_KEY_KP_Subtract: zoom_by(0.8, middle_x, middle_y); return TRUE;
	case GDK_KEY_0: case GDK_KEY_KP_0: zoom_by(1 / app.zoom_to, middle_x, middle_y); return TRUE;
	case GDK_KEY_Home: go_to(0); return TRUE;
	case GDK_KEY_End: app.scroll_to = scroll_most(); move(); return TRUE;
	default: return FALSE;
	}
	double view = high() - TOP - 40;
	switch (value) {
	case GDK_KEY_Down: app.scroll_to += 60; break;
	case GDK_KEY_Up: app.scroll_to -= 60; break;
	case GDK_KEY_Left: if (across_most() > 0) app.across_to -= 60; else { go_to(app.current - 1); return TRUE; } break;
	case GDK_KEY_Right: if (across_most() > 0) app.across_to += 60; else { go_to(app.current + 1); return TRUE; } break;
	case GDK_KEY_space: app.scroll_to += shift ? -view : view; break;
	case GDK_KEY_Page_Down: app.scroll_to += view; break;
	case GDK_KEY_Page_Up: app.scroll_to -= view; break;
	case GDK_KEY_Home: app.scroll_to = 0; break;
	case GDK_KEY_End: app.scroll_to = scroll_most(); break;
	case GDK_KEY_plus: case GDK_KEY_equal: case GDK_KEY_KP_Add: zoom_by(1.25, middle_x, middle_y); return TRUE;
	case GDK_KEY_minus: case GDK_KEY_KP_Subtract: zoom_by(0.8, middle_x, middle_y); return TRUE;
	default: return FALSE;
	}
	keep_in();
	move();
	return TRUE;
}

static void entered(GtkEntry *entry, gpointer unused)
{
	(void)unused;
	if (app.asking != ASK_PASSWORD) return;
	char *password = g_strdup(gtk_entry_get_text(entry));
	gtk_entry_set_text(entry, "");
	unlock_with(password);
	g_free(password);
}

static void resized(GtkWidget *widget, GdkRectangle *size, gpointer unused)
{
	(void)widget; (void)size; (void)unused;
	if (!app.document) return;
	/* The page being read stays in place. */
	int page = app.current;
	double into = (app.scroll - app.pages[page].top) / app.was_wide;
	lay_out();
	app.scroll = app.scroll_to = app.pages[page].top + into * page_wide();
	keep_in();
	app.scroll = app.scroll_to;
	app.side = app.side_to;
	app.across = app.across_to;
}

/* Light as designed, or dark when Linux apps are told to be dark. */
static void choose_look(void)
{
	const char *theme = g_getenv("GTK_THEME");
	gboolean dark = theme && strstr(theme, "dark");
	if (!theme) g_object_get(gtk_settings_get_default(), "gtk-application-prefer-dark-theme", &dark, NULL);
#define GREY(v) (Ink) { (v) / 255.0, (v) / 255.0, (v) / 255.0 }
	if (dark) {
		look.window = GREY(0x16); look.bar = GREY(0x2b); look.text = GREY(0xf2); look.soft = GREY(0x9c);
		look.icon = GREY(0xb4); look.empty = GREY(0x3a); look.thumb = GREY(0x6b); look.panel = GREY(0x24); look.over = GREY(0x33);
	} else {
		look.window = GREY(0xff); look.bar = GREY(0xd9); look.text = GREY(0x00); look.soft = GREY(0x5c);
		look.icon = GREY(0x5c); look.empty = GREY(0xe4); look.thumb = GREY(0x6b); look.panel = GREY(0xf6); look.over = GREY(0xe6);
	}
#undef GREY
}

int main(int count, char **words)
{
	gtk_init(&count, &words);
	const char *scale = g_getenv("AEROS_SCALE"); /* from aeros-run */
	K = CLAMP(scale ? g_ascii_strtod(scale, NULL) : gdk_screen_get_resolution(gdk_screen_get_default()) / 96, 1, 4);
	choose_look();
	app.strokes = g_array_new(FALSE, FALSE, sizeof(Stroke));
	app.hits = g_array_new(FALSE, FALSE, sizeof(Hit));
	app.hit = app.text_page = app.over = app.over_row = app.over_recent = -1;
	app.zoom = app.zoom_to = 1;
	wanted = g_array_new(FALSE, FALSE, sizeof(Want));
	kept = g_array_new(FALSE, FALSE, sizeof(Kept));

	app.window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
	gtk_window_set_title(GTK_WINDOW(app.window), "PDF Viewer");
	gtk_window_set_icon_name(GTK_WINDOW(app.window), "aeros-pdf");
	gtk_window_set_default_size(GTK_WINDOW(app.window), (int)(812 * K), (int)(556 * K));
	GtkWidget *layers = gtk_overlay_new();
	app.area = gtk_drawing_area_new();
	app.entry = gtk_entry_new();
	gtk_entry_set_width_chars(GTK_ENTRY(app.entry), 22);
	gtk_widget_set_can_focus(app.area, TRUE);
	gtk_widget_add_events(app.area, GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK | GDK_POINTER_MOTION_MASK
		| GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK | GDK_LEAVE_NOTIFY_MASK);
	gtk_widget_set_size_request(app.area, (int)(560 * K), (int)(320 * K));
	gtk_container_add(GTK_CONTAINER(layers), app.area);
	gtk_overlay_add_overlay(GTK_OVERLAY(layers), app.entry);
	gtk_container_add(GTK_CONTAINER(app.window), layers);
	gtk_widget_set_no_show_all(app.entry, TRUE);

	g_signal_connect(app.window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
	g_signal_connect(app.window, "key-press-event", G_CALLBACK(key), NULL);
	g_signal_connect(app.area, "draw", G_CALLBACK(draw), NULL);
	g_signal_connect(app.area, "size-allocate", G_CALLBACK(resized), NULL);
	g_signal_connect(app.area, "button-press-event", G_CALLBACK(pressed), NULL);
	g_signal_connect(app.area, "button-release-event", G_CALLBACK(released), NULL);
	g_signal_connect(app.area, "motion-notify-event", G_CALLBACK(moved), NULL);
	g_signal_connect(app.area, "leave-notify-event", G_CALLBACK(left), NULL);
	g_signal_connect(app.area, "scroll-event", G_CALLBACK(wheeled), NULL);
	g_signal_connect(app.entry, "changed", G_CALLBACK(find), NULL);
	g_signal_connect(app.entry, "activate", G_CALLBACK(entered), NULL);

	gtk_widget_show_all(app.window);
	gtk_widget_grab_focus(app.area);
	g_thread_unref(g_thread_new("pages", worker, NULL));
	if (count > 1) open_file(words[1]); else find_recent();
	gtk_main();
	return 0;
}
