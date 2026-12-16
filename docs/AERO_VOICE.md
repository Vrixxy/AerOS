# Aero's voice: Iris

Aero speaks with **Iris** ("hushed museum guide"), a voice of **Kitten TTS 2 Nano** by KittenML (Apache 2.0, 17M parameters, English model, 24 kHz). It runs inside `aero-brain`, AerOS's own engine, with no Python or Linux.

## Files (on the data partition, `\aero`)

| File | What | Made by |
|---|---|---|
| `kitten-en.vox` | the network's float32 weights, weight norm folded, plus Iris's 510 styles | `tools/kitten/kitten-export.py` |
| `lexicon.txt` | misaki's US dictionaries (as misaki grows them) and Kitten's CMUdict | `tools/kitten/lexicon-export.py` |
| `vocab.json` | phoneme to token | from the model repository |

The exporters run once on a PC (in WSL: `kittenml` 0.9.9, `misaki` 0.7.4, spaCy, CPU PyTorch). They also write `kitten-ref.vox` and `g2p-ref.txt`, the reference the Rust port is checked against.

## How a sentence is spoken

1. `speech::for_speech`: numbers, money, symbols and markdown become words.
2. `g2p.rs`: misaki's rules: the dictionaries with capital-letter stress, `-s`/`-ed`/`-ing`, "the"/"to" before a vowel, "a", "I", hyphenated words; then CMUdict; then the letters spelled. No part-of-speech tagger (misaki uses spaCy), so a word said by its role takes its usual form.
3. Tokens: `[0] + phonemes + [10, 0]`; the style is Iris's row for that length.
4. `voice.rs`: ALBERT (768 x 12, shared weights) → text encoder → prosody predictor (durations, pitch, loudness) → iSTFTNet decoder with a sine source (9 harmonics) → 24 kHz.
5. Like Kitten's player: the end token's frames are cut, 5 ms fades, 0.15 s between sentences.

## Checks

- `aero-brain voice-check kitten-en.vox kitten-ref.vox`: text encoder 130 dB, ALBERT 111 dB, durations exact; the waveform 25 dB. The difference starts where the vocoder takes the phase of nearly silent frequencies of its sine source, which is rounding noise in PyTorch too; every stage before it matches to over 100 dB, and it sounds the same.
- `aero-brain g2p-check lexicon.txt g2p-ref.txt`: identical to misaki on the test sentences.
- `aero-brain say <dir> "<text>" out.wav`.

## Speed (Windows, Ryzen 5600H, 8 threads)

0.8 s for 3.8 s of sound, about 4 to 5 times real time: the worker pool from the language model, AVX2 dot products and multiply-adds where the processor has them (the boot test's processor doesn't, so the plain code stays).

## In AerOS

The engine cuts an answer into sentences, and longer sentences at commas. For each piece it writes every word followed by that word's sound: byte 0x1A, a 4-byte little-endian sample count, then 24 kHz 16-bit mono samples. Where a word starts comes from the voice model's own durations. The kernel (`brain.rs`) takes the sound out of the text, caps a piece at 60 s and drops what belongs to a question that was replaced. `audio.rs` doubles it to 48 kHz stereo into a 4 s ring that the sound card's fill reads without a lock. Each word is remembered with its place in that ring and shown when the card gets there; if the voice doesn't move for 1.5 s, or there is no HD Audio card, the words are shown without it.

AERO.LOG, per answer: `voice_in` (24 kHz samples received), `voice_out` (48 kHz stereo samples mixed; over time four times `voice_in`), `sound_rate` (frames the card took per second, averaged over silence too, so it says little on its own), `sound_late` (refills that came after the card had got there).

Recordings from the test VM (`tools/live-aero.ps1`, `build/aero-live.wav`) are stretched and full of clicks, and refills come late there far more often than on the laptop. Why is not known. On the laptop refills are almost never late.

## Next

A switch to keep Aero quiet; the BART fallback for words in no dictionary.
