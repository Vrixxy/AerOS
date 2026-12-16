"""Makes Aero's sounds (warm pad, light shimmer): assets/sounds/aero-open.pcm
and aero-close.pcm, mono 16-bit 24 kHz like the other effects.
Usage: python tools/make-aero-sounds.py [output folder for the WAV previews]"""
import numpy as np, wave, sys, os
SR = 48000
out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), '..', 'build', 'sounds')
os.makedirs(out, exist_ok=True)
assets = os.path.join(os.path.dirname(__file__), '..', 'assets', 'sounds')
rng = np.random.default_rng(5)

def saw(freq, n):
    ph = 2 * np.pi * freq * np.arange(n) / SR + rng.uniform(0, 6.28)
    top = int(min(40, SR / 2 / freq))
    return sum(np.sin(k * ph) / k for k in range(1, top + 1))

def lowpass(x, cutoff):
    low = band = 0.0
    y = np.empty_like(x)
    for i in range(len(x)):
        f = 2 * np.sin(np.pi * cutoff[i] / SR)
        low += f * band
        band += f * (x[i] - low - 0.9 * band)
        y[i] = low
    return y

def swell(n, attack, hold, release):
    t = np.arange(n) / SR
    up = 0.5 - 0.5 * np.cos(np.pi * np.clip(t / attack, 0, 1))
    down = np.exp(-np.clip(t - attack - hold, 0, None) / release)
    return up * down

def pad(freqs, dur, start=0.0, attack=0.35, hold=0.2, release=0.6, cut0=350, cut1=1100, level=1.0):
    """Warm pad: each note two detuned saws per side, low-passed, the filter
    opening slowly as it swells."""
    n = int(dur * SR)
    t = np.arange(n) / SR
    cut = cut0 + (cut1 - cut0) * (0.5 - 0.5 * np.cos(np.pi * np.clip(t / (attack * 1.6), 0, 1)))
    chans = []
    for side in (-1, 1):
        x = np.zeros(n)
        for f, g in freqs:
            for c in (side * 7, -side * 3):
                x += g * saw(f * 2 ** (c / 1200), n)
        chans.append(lowpass(x, cut))
    y = np.stack(chans, 1) * swell(n, attack, hold, release)[:, None] * level
    return np.concatenate([np.zeros((int(start * SR), 2)), y])

def sub(freq, dur, start=0.0, attack=0.3, hold=0.2, release=0.6, level=1.0):
    n = int(dur * SR)
    y = np.sin(2 * np.pi * freq * np.arange(n) / SR) * swell(n, attack, hold, release) * level
    return np.concatenate([np.zeros((int(start * SR), 2)), np.stack([y, y], 1)])

def shimmer(freq, dur, start=0.0, attack=0.5, hold=0.1, release=0.7, level=1.0):
    """Light: a quiet high sine pair with a slow shimmer between the sides."""
    n = int(dur * SR); t = np.arange(n) / SR
    e = swell(n, attack, hold, release) * level
    l = np.sin(2 * np.pi * freq * t) * (0.8 + 0.2 * np.sin(2 * np.pi * 3.1 * t))
    r = np.sin(2 * np.pi * freq * 1.002 * t) * (0.8 + 0.2 * np.sin(2 * np.pi * 2.7 * t + 1))
    return np.concatenate([np.zeros((int(start * SR), 2)), np.stack([l * e, r * e], 1)])

def droplet(start=0.0, f0=1150, rise=0.75, decay=0.045, level=1.0, pan=0.0):
    """A water drop: a soft tick, then the bubble ringing and rising in pitch."""
    n = int(0.25 * SR); t = np.arange(n) / SR
    f = f0 * (1 + rise * (1 - np.exp(-t / 0.03)))
    ring = np.sin(2 * np.pi * np.cumsum(f) / SR) * np.exp(-t / decay) * np.clip(t / 0.0015, 0, 1)
    tick = rng.standard_normal(n) * np.exp(-t / 0.0015) * 0.15
    y = (ring + tick) * level
    return np.concatenate([np.zeros((int(start * SR), 2)), np.stack([y * (1 - pan), y * (1 + pan)], 1)])

def mix(*parts, length):
    m = np.zeros((int(length * SR), 2))
    for p in parts:
        m[:len(p)] += p[:len(m)]
    return m

def room(x, seconds=1.6, wet=0.32):
    """Soft hall: convolution with a dark, decaying noise tail."""
    n = int(seconds * SR); t = np.arange(n) / SR
    ir = rng.standard_normal((n, 2)) * np.exp(-t / (seconds / 5))[:, None]
    spec = np.fft.rfft(ir, axis=0); fr = np.fft.rfftfreq(n, 1 / SR)
    spec *= (1 / (1 + (fr / 3500) ** 2))[:, None]
    ir = np.fft.irfft(spec, n, axis=0); ir /= np.abs(ir).sum(0).max() / 12
    L = len(x) + n
    y = np.stack([np.fft.irfft(np.fft.rfft(x[:, c], L) * np.fft.rfft(ir[:, c], L), L) for c in range(2)], 1)
    y[:len(x)] *= 1
    dry = np.zeros_like(y); dry[:len(x)] = x
    return dry + y * wet / (np.abs(y).max() / max(np.abs(x).max(), 1e-9) + 1e-9)

def save(name, x, length):
    x = room(x)[: int(length * SR)]
    fade = int(0.25 * SR); x[-fade:] *= np.linspace(1, 0, fade)[:, None] ** 2
    x = np.tanh(x / np.abs(x).max() * 1.1); x = x / np.abs(x).max() * 10 ** (-6 / 20)
    with wave.open(os.path.join(out, name), 'wb') as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR); w.writeframes((x * 32767).astype('<i2').tobytes())

A1, A2, E3, A3, Cs4, E4, B4, Cs5, E6 = 55.0, 110.0, 164.81, 220.0, 277.18, 329.63, 493.88, 554.37, 1318.51
D2, A2_, D3, Fs3, A3_, Cs4_, Fs5 = 73.42, 110.0, 146.83, 185.0, 220.0, 277.18, 739.99


def pcm24(name, wav_name):
    """Mono 24 kHz copy of a 48 kHz stereo preview, for the kernel."""
    with wave.open(os.path.join(out, wav_name)) as w:
        x = np.frombuffer(w.readframes(w.getnframes()), '<i2').astype(float).reshape(-1, 2).mean(1)
    spec = np.fft.rfft(x)
    spec[len(spec) // 2:] = 0
    y = np.fft.irfft(spec, len(x))[::2]
    with open(os.path.join(assets, name), 'wb') as f:
        f.write(np.clip(np.round(y), -32768, 32767).astype('<i2').tobytes())

# Open: a deep warm A-major-ninth pad with a faint high shimmer.
save('aero-open.wav', mix(
    pad([(A2, .5), (E3, .35), (A3, .3), (Cs4, .22), (B4, .12)], 2.4, 0.0, attack=0.45, hold=0.25, release=0.55, level=0.55),
    sub(A1, 2.4, 0.0, attack=0.4, hold=0.25, release=0.5, level=0.35),
    shimmer(E6, 2.4, 0.19, attack=0.5, release=0.6, level=0.05),
    length=2.55), 2.55)

# Close: the pad settles down and fades.
save('aero-close.wav', mix(
    pad([(A2, .5), (E3, .35), (A3, .25)], 1.5, 0.0, attack=0.12, hold=0.05, release=0.4, cut0=900, cut1=300, level=0.5),
    sub(A1, 1.5, 0.0, attack=0.1, hold=0.05, release=0.4, level=0.35),
    length=1.4), 1.4)

pcm24('aero-open.pcm', 'aero-open.wav')
pcm24('aero-close.pcm', 'aero-close.wav')
print("ok")
