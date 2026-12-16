# Exports Kitten TTS 2 Nano (en) for aero-brain: folded weights + Iris's voice pack, and reference
# outputs of every stage for one sentence with the random parts switched off.
import json, os, struct, sys, numpy as np, torch
from safetensors.numpy import load_file
from kittenml import KittenTTS
ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
KITTEN = os.path.join(ROOT, "build", "models", "kitten")
D = OUT = KITTEN

def write(path, tensors):
    with open(path, "wb") as f:
        f.write(b"AEROVOX1" + struct.pack("<I", len(tensors)))
        for name, a in tensors.items():
            a = np.ascontiguousarray(a, dtype=np.float32)
            n = name.encode()
            f.write(struct.pack("<H", len(n)) + n + struct.pack("<B", a.ndim))
            f.write(struct.pack(f"<{a.ndim}I", *a.shape))
            f.write(a.tobytes())

w = load_file(f"{D}/kitten_tts_2_nano_en.safetensors")
out = {}
for k, v in w.items():
    if k.endswith(".weight_v"):
        p = k[:-9]
        g = w[p + ".weight_g"]
        norm = np.sqrt((v.astype(np.float64) ** 2).reshape(v.shape[0], -1).sum(1)).reshape(g.shape)
        out[p + ".weight"] = (g * v / norm).astype(np.float32)
    elif k.endswith(".weight_g") or k.startswith("bert.pooler"):
        continue
    else:
        out[k] = v
pack = np.load(f"{D}/voices_en.npz")
out["voice.iris"] = pack["iris"]
write(f"{OUT}/kitten-en.vox", out)
print("weights", len(out), sum(a.size for a in out.values()))

# Reference run, noise off.
torch.randn_like = lambda x, *a, **k: torch.zeros_like(x)
torch.rand = lambda *s, **k: torch.zeros(*s, device=k.get("device"))
m = KittenTTS(D)
ps = m.phonemize("Hi, I'm Aero. The capital of France is Paris.", "en")[0]
tok = m._tokens(ps)
style = pack["iris"][min(len(tok) - 1, 509)][None].astype(np.float32)
net = m._torch_model("en")
mods = net.net
ref = {"tokens": np.array(tok, np.float32), "style": style}
def hook(name):
    def f(mod, inp, outp):
        o = outp[0] if isinstance(outp, tuple) else outp
        ref[name] = o.detach().float().numpy()
    return f
for name, mod in [("t_en", mods.text_encoder), ("bert", mods.bert), ("d_en", mods.bert_encoder),
                  ("dur_enc", mods.predictor.text_encoder), ("dur_lstm", mods.predictor.lstm),
                  ("dec_encode", mods.decoder.encode), ("dec_decode3", mods.decoder.decode[3]),
                  ("gen_ups0", mods.decoder.generator.ups[0]), ("gen_post", mods.decoder.generator.conv_post),
                  ("gen_noise0", mods.decoder.generator.noise_res[0]), ("gen_source", mods.decoder.generator.m_source)]:
    mod.register_forward_hook(hook(name))
F0N = mods.predictor.F0Ntrain
def keep(x, s):
    F0, N = F0N(x, s); ref["F0"] = F0.numpy(); ref["N"] = N.numpy(); ref["en"] = x.numpy(); return F0, N
mods.predictor.F0Ntrain = keep
wav, dur = net(tok, style, 1.0)
ref["wav"] = wav; ref["dur"] = dur.astype(np.float32)
write(f"{OUT}/kitten-ref.vox", ref)
print("phonemes", ps); print({k: v.shape for k, v in ref.items()})
import soundfile as sf; sf.write(os.path.join(ROOT, "build", "sounds", "iris-ref-quiet.wav"), wav, 24000)
