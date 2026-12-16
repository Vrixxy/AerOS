# misaki's US dictionaries (as misaki grows them) plus Kitten's CMUdict, one file for aero-brain:
# word TAB phonemes, or word TAB DEFAULT=..|NOUN=..|VBD=.. for words said by their part of speech.
# Lines starting with "~" are CMUdict (used only when misaki has nothing).
import json, os, misaki
from misaki.en import Lexicon
ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
KITTEN = os.path.join(ROOT, "build", "models", "kitten")
D = os.path.dirname(misaki.__file__) + "/data"
lex = Lexicon(False)
out = []
def line(word, v):
    if isinstance(v, dict):
        v = "|".join(f"{k}={'' if p is None else p}" for k, p in v.items())
    return f"{word}\t{v}"
for name, d in (("gold", lex.golds), ("silver", lex.silvers)):
    out.append(f"#{name}")
    out += [line(w, v) for w, v in d.items() if "\t" not in w and "\n" not in w]
cmu = json.load(open(os.path.join(KITTEN, "g2p", "cmu_misaki_us.json")))
out.append("#cmu")
out += [line(w, v) for w, v in cmu.items()]
open(os.path.join(KITTEN, "lexicon.txt"), "w", encoding="utf-8").write("\n".join(out) + "\n")
print(len(out))
# Reference phonemes for testing the Rust port.
from misaki import en
g = en.G2P(trf=False, british=False, unk="")
tests = ["Hi, I'm Aero. The capital of France is Paris.",
         "You can lock the screen by pressing the Super and L keys together.",
         "The sky appears blue because of how sunlight interacts with Earth's atmosphere.",
         "I don't know, but it's about twenty-five percent bigger than you might think.",
         "Open the Settings app and choose Network, then turn on Wi-Fi.",
         "She walked to the store, bought apples and was cooking dinner."]
with open(os.path.join(KITTEN, "g2p-ref.txt"), "w", encoding="utf-8") as f:
    for t in tests:
        f.write(t + "\t" + g(t)[0] + "\n")
print(open(os.path.join(KITTEN, "g2p-ref.txt"), encoding="utf-8").read())
