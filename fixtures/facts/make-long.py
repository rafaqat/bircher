"""Makes long-all-hands.txt from four of the meetings, with talk that holds no fact between them."""
import pathlib

here = pathlib.Path(__file__).parent
FILLER = [
    "Maya: Before we go on, does anyone need a short break?",
    "Tom: I'm fine. Maybe just a coffee.",
    "Maya: Same. The machine on the third floor is broken again, by the way.",
    "Tom: Still? That thing has been broken more than it has worked.",
    "Priya: I bring my own now. Life is too short for that machine.",
    "Maya: Fair. Okay, is everybody back?",
    "Tom: Yes. Can you all see my screen?",
    "Priya: We can see it. It's a bit small though.",
    "Tom: Let me zoom in. Better?",
    "Priya: Much better. Thanks.",
    "Maya: Okay. Let's move to the next part.",
]
PADDING = 14  # times the filler block, before the first part and between parts

speech, gold = [], []
for part, name in enumerate(["standup", "budget", "hiring", "product-sync"]):
    for _ in range(PADDING):
        speech += FILLER
    body, labels = (here / f"{name}.txt").read_text().split("== gold\n")
    for line in body.splitlines()[1:]:
        if line.startswith("note:") or "} note:" in line:
            continue
        if line.startswith("{"):
            ids, rest = line[1:].split("} ", 1)
            line = "{" + ",".join(f"p{part}{i}" for i in ids.split(",")) + "} " + rest
        speech.append(line)
    gold += [f"p{part}{label}" for label in labels.splitlines() if label.strip()]
(here / "long-all-hands.txt").write_text(
    "# All-hands, four parts\n" + "\n".join(speech) + "\n== gold\n" + "\n".join(gold) + "\n"
)
print(len(speech), "lines,", len(gold), "facts")
