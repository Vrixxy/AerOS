# Aero: the AerOS voice assistant

Aero listens, understands and answers out loud, all on the machine.

| Part | Choice | Licence |
|---|---|---|
| Speech to text | Whisper (whisper.cpp, small English model) | MIT |
| Brain | Gemma 4 E4B (instruction-tuned, quantised GGUF) | Apache 2.0 |
| Voice | KittenTTS 2 nano, voice "Iris" (ONNX, 24 kHz) | Apache 2.0 |

Not used: the big `kitten-tts-2` model (Stellon Labs Community License, revenue cap).

## Where it runs

First version: inside the Linux guest (whisper.cpp, llama.cpp, ONNX Runtime), started on demand. AerOS owns the microphone, the UI and every action:

- The guest gets audio in and gives text and audio back, nothing else (rule 7: the guest is hostile).
- Anything Aero asks AerOS to do (open an app, set a timer, change a setting) is a fixed, allow-listed request that AerOS checks. Anything that changes data or settings needs the user's OK in the UI.

The model files (several GB) live in AerOS storage, not in the guest's 2.4 GB app area. A native engine in AerOS can replace the guest later behind the same interface.

## Hardware

The laptop's microphone is a digital mic array on AMD's audio co-processor (ACP, PCI `1022:15e2`, "Microphone Array (AMD Audio Device)" in Windows). It is not on the Realtek HDA codec. AerOS needs a new ACP PDM capture driver; QEMU can't emulate it, so it can only be tested on the laptop.

## Milestones

1. **UI** (Figma, comment "Voice assistent named Aero"). Super+C, or Spotlight "Ask Aero", opens it; Escape closes it. You can type into it.
2. Microphone driver (ACP PDM) with a level meter in Settings > Sound. **Written** (`kernel/src/acp_mic.rs`), to be tried on the laptop.
3. Model storage and a one-time download with progress (Gemma, Whisper, Kitten).
4. Speech to text (Whisper) → text in the Aero box.
5. Gemma answers (streamed into the box).
6. Iris speaks the answer (Kitten nano → AerOS mixer).
7. Actions on AerOS (allow-listed, confirmed when they change something). **Typed commands done** (`kernel/src/aero_commands.rs`), without the model.

## Design (Figma frame 1237x751 → AerOS design units x0.608)

**Text box** (Group 237):
- Pill 273x42 Figma (166x26 units), fully round, white 80%.
- Text "Type to Aero": CH Dom Round Regular 12, black, 525-482 = 43 px from the pill's left.
- AI icon 15x13 at (20,14) in the pill. Mic 9x20 at (247,10).
- Inner shadows:
  - x-3 y0 blur 4, #FF00DD 54%;
  - x3 y0 blur 7.4, #FF005D 54%.
- Drop shadows:
  - x0 y-1 blur 15, #FF6F00 54%;
  - x0 y4 blur 15, #006FFF 54%.
- Motion:
  - position: centre from the screen's top edge down 60 px (to a pill top of 60 px), linear over 259 ms;
  - scale: 0 → 100%, spring stiffness 100, damping 15, mass 1.

**Screen stroke** (on the wallpaper frame):
- 1 px black inside stroke.
- Inner shadows, all blur 25:
  - x0 y5 #FF6F00 54%;
  - x-8 y-10 #FF00DD 25%;
  - x7 y4 #FF005D 54%;
  - x2 y-9 #006FFF 54%.
- Figma had no animation for it. AerOS animates it:
  - the colours flow slowly around the edge;
  - the glow breathes while idle;
  - later it follows the voice level while listening or speaking.
