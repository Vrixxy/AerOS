# aero-brain: native Gemma 4 E4B engine

`userspace/aero-brain` is a Rust std program (target `x86_64-unknown-linux-musl` on AerOS; it also builds and runs on Windows for testing against the real model). It runs in user mode because the kernel is built without SSE, while user programs get x87/SSE/AVX state (arch/fpu.rs).

- **Model:** `gemma-4-E4B-it-Q4_0.gguf` from huggingface.co/ggml-org/gemma-4-e4b-it-GGUF (Apache 2.0). 4,590,807,392 bytes, SHA-256 `a555b900214b477d8880e7832e0b8925e139b0159640036b09fe472b6f2097f2`. Local copy: `build/models/`.
- **Storage on AerOS:** the file is over FAT32's 4 GB limit, so it has to be split into parts.

## Forward pass

Read from llama.cpp `src/models/gemma4.cpp` (MIT); a copy is in `build/ref/`. Per token:

1. **Embedding:** `x = tok_embd[token] * sqrt(n_embd)`.
2. **Per-layer embeddings (PLE).** `n_embd_per_layer` values per layer:
   - `ple = per_layer_tok_embd[token] * sqrt(n_embd_per_layer) / sqrt(2)`, reshaped to `[n_layer][n_embd_per_layer]`.
   - `proj = rms_norm(per_layer_model_proj @ x, eps / (1/n_embd))`, per layer slice, times `per_layer_proj_norm / sqrt(2)`.
   - `inp_per_layer = proj + ple`.
3. **For each layer `il` (42 in E4B):**
   1. `h = rms_norm(x) * attn_norm`.
   2. `q = wq @ h`, split into heads, then `rms_norm(q) * attn_q_norm`, then RoPE.
   3. **Keys and values.** Only layers below `n_layer_kv_from_start = n_layer - shared_kv_layers` compute their own:
      - `k = wk @ h`, then `rms_norm(k) * attn_k_norm`, then RoPE;
      - `v = wv @ h` (or `k` when there is no `wv`), then `rms_norm(v)` with no weight.
      - Shared layers reuse the cache of layer `n_layer_kv_from_start - (swa ? 2 : 1)`.
   4. **Attention:** attention scale 1.0 (no `1/sqrt(d)`). Sliding-window layers see the last `n_swa` positions only, and their head size is `key_length_swa`. Global layers use `rope_freqs` (proportional RoPE) and their own `rope.freq_base`.
   5. `a = rms_norm(wo @ attn) * attn_post_norm`, then `x = x + a`.
   6. **Feed-forward:** `f = rms_norm(x) * ffn_norm`, then `f = ffn_down @ (gelu(ffn_gate @ f) * (ffn_up @ f))`. `n_ff` can differ per layer.
   7. `x = x + rms_norm(f) * ffn_post_norm`.
   8. **Per-layer embedding step:** `g = gelu(per_layer_inp_gate @ x) * inp_per_layer[il]`, then `x = x + rms_norm(per_layer_proj @ g) * per_layer_post_norm`.
   9. If `out_scale` exists, `x *= out_scale`.
4. **Output:** `logits = output(or tok_embd) @ (rms_norm(x) * output_norm)`. If `final_logit_softcapping` is set, `logits = cap * tanh(logits / cap)`.

The sliding-window pattern, head sizes, `n_swa`, the epsilon and the RoPE bases are all read from the GGUF metadata: `aero-brain info <file>` lists them.

**E4B Q4_0 values** (from `aero-brain info`):

| Parameter | Value |
|---|---|
| Layers | 42 |
| `n_embd` | 2560 |
| Heads | 8, with 2 KV heads |
| Head size | 512 global, 256 sliding |
| `n_swa` | 512 |
| Shared-KV layers | 18 (own KV in layers 0..24) |
| `n_ff` | 10240 |
| PLE | 256 x 42 = 10752 |
| Vocabulary | 262144 (tokenizer model "gemma4", BOS 2, EOS 1) |
| Epsilon | 1e-6 |
| RoPE base | 1e6 global, 1e4 sliding (`rope_freqs` [256] for global) |
| Logit softcap | 30 |
| Default sampling | temp 1.0, top-k 64, top-p 0.95 |

**Tensor types:**
- `token_embd` is Q8_0 [2560 x 262144]; there's no separate output tensor, so it is tied.
- `per_layer_token_embd` is Q4_0; `per_layer_model_proj` is BF16.
- Matrices are Q4_0 and norms are F32.

**Tensor names per layer:**
- `attn_q`, `attn_k`, `attn_v`, `attn_output`, `attn_q_norm`, `attn_k_norm`, `attn_norm`;
- `post_attention_norm`, `ffn_gate`, `ffn_up`, `ffn_down`, `ffn_norm`, `post_ffw_norm`;
- `inp_gate`, `proj`, `post_norm` (the PLE step);
- `layer_output_scale`.

## Milestones

1. **Done.** GGUF reader with every count and length capped; `info` command.
2. **Done (scalar).** Q4_0 / Q8_0 / F16 / BF16 / F32 row dot products; matrix-vector products split over threads.
3. **Done.** Tokenizer (`src/tokenizer.rs`) and the chat format `<bos><|turn>user\n...<turn|>\n<|turn>model\n`.
4. **Done.** Forward pass and greedy generation (`src/model.rs`), checked on 2026-12-13 on the Windows host (5600H, 12 threads):
   - "What is the capital of France?" gives "The capital of France is Paris."
   - Speed: about 0.4 tokens/s; a 21-token prompt takes 47 s to read.
5. **Speed, partly done (12-13).**
   - Done:
     - inputs quantised to 8-bit blocks, with integer AVX2 dot products for Q4_0 and Q8_0 (`src/kernels.rs`, scalar fallback checked against them);
     - a persistent spin-then-sleep thread pool in which the caller is worker 0 (`src/pool.rs`);
     - F32 tables cached at load;
     - a lookup table for f16 scales.
   - Result: 0.4 → 5.1-5.5 tokens/s; a 21-token prompt reads in 2.3-3.9 s.
   - The default is all threads minus 4 (8 on the 5600H). On a busy Windows desktop the slowest thread sets every matrix's pace, so 8 beat 12.
   - `AERO_PROFILE=1` prints time per matrix kind.
   - The Q4_0 layers stream at about 20 GB/s and the Q8_0 output table at about 27 GB/s, so this is now memory-bound.
   - Next:
     - multi-token prediction with Google's drafter (`mtp-gemma-4-E4B-it-Q4_0.gguf`, 60 MB, same repo), expected 2-3x;
     - prompt read as a batch;
     - on AerOS, 2 MiB pages for the weights (fewer TLB misses).
5b. **Batching and drafter (12-13 evening).**
   - `forward(tokens, cache, every)` runs a batch in one pass over the weights and returns logits plus final hidden states.
   - Q4_0 rows are multiplied against up to 8 inputs with each block unpacked once (`dot_q4_0_multi`, sizes fixed at compile time).
   - BF16/F16 matrices are repacked to Q8_0 at load.
   - Multi-token prediction with Google's drafter (`mtp-<model>.gguf`, used automatically when it sits next to the model):
     - Inputs: the target's token embedding × sqrt(2560), concatenated with the target's final hidden state, then `nextn.pre_projection`.
     - 4 small layers (n_embd 256) that read the target's cached K/V of layer 22 (sliding) and 23 (global), from llama.cpp's `share` rule (n_layer-2 / n_layer-1 resolved through kv_source).
     - Every guess uses the same position.
     - Its output goes through `nextn.post_projection` back to 2560 for the next guess.
   - Greedy checking keeps guesses up to the first mismatch plus one bonus token; `truncate` drops the rest of the cache.
   - Measured on the 5600H (Windows, busy desktop):
     - plain 5.3-5.9 tokens/s;
     - drafter 1 ahead 5.5-6.7 tokens/s (best);
     - 2 ahead 5.9, 3 ahead 4.8. About 2.7 guesses are accepted per pass at 4 ahead, but checking costs too much maths.
   - Microbenchmark (`aero-brain bench`): Q4_0 costs 3.4 ns/block with one input and 1.8 ns per block-input with 8. The maths is the limit now, not memory.
   - Batched output can differ from one-at-a-time output at near-ties (summation order). Both are valid answers.
   - Next ideas:
     - unsigned-nibble kernel (maddubs on raw nibbles plus a per-block 8·Σx correction) to drop the sign ops;
     - 2 rows per pass;
     - run on AerOS (full clocks, nothing else on the cores, 2 MiB pages).
6. Sampling (temperature 1.0, top-k 64, top-p 0.95 from the GGUF), stopping on `<turn|>`, and the thinking channel.
7. Run on AerOS: split-file loader and model storage (over FAT32's 4 GB limit), then hook up the Aero UI.

Run on Windows: `cargo build --release` in `userspace/aero-brain` (`RUSTFLAGS=-C target-cpu=native` for host speed), then `target/release/aero-brain run build/models/gemma-4-E4B-it-Q4_0.gguf "question" 32`.

## Running on AerOS (decided 2026-12-13)

**Blockers found:**
- **Storage:** the laptop's AerOS partition (8 GB FAT32 EFI) has 0.1 GB free.
  - The user chose a **new AerOS data partition**: shrink Windows by 10-20 GB in Windows Disk Management and format the space FAT32.
  - AerOS identifies it by its GPT partition GUID, which the user approves once in the UI. The label is not trusted (rule 5).
  - Model files are split into parts under 4 GB.
- **Memory:** a process can map only 128 page tables x 512 x 4 KiB = 256 MiB (`PROCESS_TABLE_PAGES`, arch/paging.rs). Gemma needs 5-6 GB in one process.
  - Fix: a larger per-process mapping area, ideally 2 MiB pages for big file-backed or anonymous mappings.
  - This is a kernel memory change: full `tools/test.ps1` before installing.

**Order:**
1. Per-process memory limit plus 2 MiB pages.
2. Data partition support (GUID approval in Settings).
3. Split-file model loader.
4. Build `aero-brain` for x86_64-unknown-linux-musl and add it to /bin.
5. Connect the Aero box: Enter sends the text, the answer streams back.


## Status 2026-12-14

- **Storage: done.** The 32 GiB `AERODATA` partition exists (FAT32, after Ubuntu was removed). The kernel mounts it at `/storage` once the user picks it in Settings > About > Data disk (`kernel/src/datapart.rs`, trusted by GPT GUID only). Files shows it as "AerOS data".
- **Split files: done.** `aero-brain` reads `<model>.000`, `.001`, ... as one file (`src/split.rs`), so models over FAT32's 4 GiB limit work. Planned layout: `/storage/aero/gemma-4-E4B-it-Q4_0.gguf.000..002` (2 GiB parts) and `/storage/aero/mtp-gemma-4-E4B-it-Q4_0.gguf`. Windows-side copy script: `build/ownboot/copymodel.ps1` (needs admin, checks SHA-256).
- **Memory: next.** A process's address space is one contiguous block of `PROCESS_TABLE_PAGES` (128) page tables inside a single page directory, so the window is 256 MiB and can never exceed 1 GiB. Gemma needs about 5 GiB.
  - Plan: a separate per-process "large area" of 2 MiB pages in its own page directories (one PDPT entry per GiB), allocated on demand, used by `mmap` requests of 64 MiB or more.
  - Must cover: user-pointer checks (`ACTIVE_USER_START/END` would have to include the area, or check it separately), page faults, `munmap`, `fork` (refuse to copy the area, or share it read-only), exit/teardown freeing, and a per-process cap (rule 22).
  - Boot self-test: map 3 GiB, touch every 2 MiB page, unmap, confirm the frames come back.
  - This is a big change: full `tools/test.ps1` before installing.

## Voice text and system prompt (2026-12-14)

- **System prompt** (`src/persona.rs`): Gemma 4's own system turn (`<|turn>system`). It tells Aero to answer in one to three spoken sentences, with no markdown, emoji or symbols, in English, to be honest about what it can't do (no screen, internet or settings access), and where things are in Settings. It stays fixed so its cached state can be reused: the date and time go in the user turn (`AERO_NOW`), not the system turn.
- **Typed text can't fake a turn.** Only the template's markers become control tokens. The question is encoded as plain text (`Tokenizer::encode_text`), so a typed or pasted `<turn|>` stays text.
- **Speech text** (`src/speech.rs`): what the voice reads. The model is asked to write plainly, and this is the safety net when it doesn't:
  - markdown (bold, headings, lists, tables, links) becomes plain sentences, emoji and stray symbols go, and code blocks become "The code is on screen.";
  - symbols become words: "~25%" is "about twenty-five percent", "5-10 min" "five to ten minutes", "->" "to", "&" "and";
  - numbers, money, times, dates, years, ordinals, fractions, units and model numbers are spelled out ("$4.99", "5:30 pm", "2026-12-14", "1990s", "5600H");
  - web addresses are said as the site name ("github dot com").
- `Sentences` cuts streamed text into whole sentences (never inside "3.5", "Mr." or a code block), so the voice can start on the first sentence while the rest is written.
- Try it: `aero-brain speak "<text>"`, or `AERO_SPEECH=1 aero-brain run ...` to see each sentence as the voice would read it.
- **Prompt cost:** the system prompt is about 325 tokens and takes about 40 s to read on the 5600H under Windows. So `aero-brain chat <model>` stays running: it reads the system prompt once, then takes one question per line on stdin and rewinds the cache to the end of the system prompt before each one. A question then reads in about 2 s plus 1 s per 10 words of the answer. A line starting with U+0001 sets the date and time given with later questions (typed questions can't contain it). Each answer ends with a line holding only U+001E, so the desktop knows it is complete. Questions are cut at 2000 characters.
- Measured: "What is 15% of 80?" gave "Fifteen percent of eighty is twelve." A request for a markdown table got a spoken offer instead. A typed `<turn|>` stayed plain text.
- Later: save the cache after the system prompt to `/storage/aero` so even the first start skips the 40 s.

## Speed pass (2026-12-14 night)

With the 325-token system prompt in the cache, attention had become the largest cost: 114 ms of a 290 ms step, on one thread with scalar maths.

| Change | Effect (per token, Windows, 8 threads) |
|---|---|
| Attention split over the workers by (query, head), dot products with 8 running sums (vectorised); same code for the drafter | 114 → 10 ms |
| `gelu(gate) * up` split over the workers | 15 → 4 ms |
| RoPE speeds `base^(-2i/d)` worked out once per layer, not per head and token | 5 → 2 ms |
| Matmul rows handed out in chunks of 32 as workers ask (a paused worker delays only its chunk) | within noise on Windows; kept for AerOS |

- Result: 4.2 → 7.0 tokens/s. The system prompt reads in about 29 s (was 37.5) and a question in about 1.3 s (was 2.2). Answers are unchanged apart from near-ties.
- Drafter: 1 ahead is still best (2 ahead 5.6, 3 ahead 5.0 tokens/s).
- Threads: 10 measured 5.4-7.5, 12 collapses to 2-3 tokens/s on a busy Windows desktop, so the default stays at all but four. Retune on AerOS.
- Tried and dropped: an unsigned-nibble Q4_0 kernel (weights 0..15, the -8 taken off with a per-block input sum). The benchmark was too noisy to show a gain, so it was not kept.
- What is left per token: the FFN matrices about 92 ms, the Q8_0 output table 17 ms, attention projections about 20 ms. That is the Q4_0 kernel itself. Next: 2 MiB pages and full clocks on AerOS, and a top-k check with a Q4_0 copy of the output table (exact top-64 recomputed in Q8_0).

## Running inside AerOS (2026-12-15)

- **Memory:** `kernel/src/arch/paging/bigarea.rs`. Up to 8 GiB per program in the free PDPT slots next to its window, in 2 MiB chunks from the main allocator (the program pool holds 1 GiB for everyone). `mmap` uses it only when the window is full and the request is 1 MiB or more, so older programs behave as before. Memory is taken at `mmap` and cleared at first touch; a page bitmap makes partial `munmap` exact; `fork` is refused; nothing is swapped. Measured need: 4.95 GB (model files 4.65 GB).
- **Engine process:** `kernel/src/brain.rs` starts `/bin/aero-brain chat <model> 220` with no capabilities, its input and output on pipes. Protocol: U+001E ends start-up and each answer; a line starting with U+0001 sets the clock. The desktop calls `brain::poll` once per main-loop turn. Started when Aero opens, stopped after 10 idle minutes.
- **Card:** each word gets its own time (`aero_born`) when it is complete, so the ink animation follows the engine's pace.
- **Disk:** reads of 32 KiB or more from NVMe bypass the block cache and move up to 128 KiB per command.
- Next: keep the state after the system prompt on disk, so the first answer doesn't wait for it; tune threads on AerOS.

## Fast start (2026-12-15)

- The engine runs from sign-in on, asleep: tokenizer, small tensors, drafter and the system prompt's cache, 0.24 GB. U+0003 on its input reads the weights in (sent when Aero opens), U+0002 lets them go (a minute after it closes); a question wakes it by itself.
- `per_layer_token_embd.weight` (1.6 GB) is never loaded: a token needs one 6 KB row, read from the file. Awake: 3.27 GB instead of 4.95.
- The system prompt's keys and values are saved as `<model>.prompt` (37 MB, checksum, tagged with the prompt text and model size), so changing the prompt rebuilds it.
- Windows, 5600H: ready in 1.8 s (was 46), first word about 3 s after a question when fully asleep.
- Threads: one per processor with no long job (`smp::free_processors`), passed as the third argument.
- The first laptop run crashed AerOS: `switch_state`'s 35 KB frame on a 32 KB processor stack overwrote the next processor's.

## First answers on AerOS (2026-12-16)

`tools/live-aero.ps1` (with `tools/make-aero-disk.sh`) runs the real engine and model in a VM with the laptop's disk layout. It showed four faults one after another:

1. **"Getting ready" for good.** Not seeks, as first suspected: AerOS Shield scanned the first 32 MB of a file at every open, and the engine reopened its parts about 170 times while starting and once per token later. Shield now remembers clean contents (`datafs::ContentStamp`), and the engine keeps its parts open and reads tensors in file order.
2. **Exit 139.** Two worker threads touched the same untouched page; the second found it present and that counted as a crash (`process_swap_in`, also `process_cow_fault`).
3. **Exit 134, "memory allocation of 10240 bytes failed".** Large blocks filled the 256 MiB window and the big area refused anything under 1 MiB. Small requests now share its chunks and large ones skip the window.
4. Reads: up to 4 MiB per call, eight NVMe commands at once.

### The other half: waiting for the desktop

The first laptop run had a second cause that a VM at the lock screen didn't show. AerOS has one kernel lock, and the desktop held it for a whole frame (34 ms on the laptop with Aero's glow moving), including the wait for the screen's refresh. Each system call, page fault and clock tick of the engine waited for the next gap. Start-up made about 25,000 of them.

| Change | Ready after (VM, Aero open) |
|---|---|
| Before | never |
| Engine: own small-block allocator (`src/heap.rs`), 1 MiB header reads, files kept open (16,000 calls → 350) | 114 s |
| Clock ticks skip the wait while the kernel is busy (`scheduler::skip_tick`) | 97 s |
| Memory filled from one end comes in growing pieces (`populate_near`), longer gaps between frames (`share_kernel`) | 52 s |
| Gaps between layers (`breathe`), screen wait and picture copy outside the lock | 8.7 s |

Rules that come from it: a program under AerOS should make few, large system calls; the desktop must not wait for a device while it holds the kernel lock; `breathe()` may only be called where no other lock is held.

`tools/live-aero.ps1` now drives the real desktop: it types into Aero's box and prints the answers; `tools/aero-shots.py` takes screenshots meanwhile.

## Pictures

`src/vision.rs`, from Gemma 4's "gemma4v" encoder (the `v.` and `mm.input_projection` tensors of mmproj-gemma-4-E4B-it-Q8_0.gguf; its hearing part, `a.`, is not used). Steps:

1. The picture is shrunk to whole 48 x 48 cells, at most as many as the words asked for (70 to 1120; AerOS uses 160), as values from -1 to 1.
2. Every 16 x 16 patch becomes 768 values, plus a learned place for its column and one for its row.
3. 16 layers: RMS norms before and after each step, 12 heads of 64 with query and key norms, rotary positions (base 100) that turn half of each head with the column and half with the row, every patch looking at every other, and a gated GELU. Inputs and outputs of each matrix are held to the range stored with it.
4. 3 x 3 patches are averaged into one word, scaled by the square root of 768, normed and projected to 2560 values.

The language model reads those rows between `<|image>` and `<image|>` like words, without the usual embedding scale and with token 0 for the per-layer embeddings. Checked by what it says about real pictures (an AerOS dialog, a newspaper front page), not number by number against another implementation.

`aero-brain see <model> <mmproj> <picture.ppm> <question> [words]` asks about a picture from the command line.
