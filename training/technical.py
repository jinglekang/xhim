"""Technical identifiers and spelling evidence from the training partition."""
from collections import Counter, defaultdict
import re

from paths import PROCESSED
from prepare import document_split, mdn_documents

WORD = re.compile("[a-zA-Z][a-zA-Z0-9]*")


def cues(text, match):
    left = text[:match.start()].rstrip()[::-1]
    right = text[match.end():].lstrip()
    yield (left[:1] or "$") + (right[:1] or "$")
    for side, context in enumerate((left, right)):
        chars = re.match("[一-鿿]*", context)[0]
        if not chars:
            yield str(side) + "$"
        for n in range(1, min(3, len(chars))+1):
            yield str(side) + chars[:n]
        for i in range(1, min(8, len(chars)-1)):
            yield "*" + chars[i:i+2]


def useful_clue(key, observed, variants):
    """Require support and drop clues that only restate a dominant spelling."""
    if key.startswith("@"):
        return observed.total() >= 10
    forms = variants.get(key.partition(":")[0])
    if not forms or observed.total() < 3:
        return False
    if len(observed) > 1:
        return True
    total = sum(count for _, count, _ in forms)
    return all(count * 10 < 9 * total for word, count, _ in forms if word in observed)


def technical(english):
    forms = defaultdict(Counter)
    identifiers = defaultdict(Counter)
    nearby = defaultdict(Counter)
    for line in (PROCESSED / "mdn.txt").read_text(encoding="utf8").splitlines():
        for match in WORD.finditer(line):
            word = match[0]
            key = word.lower()
            forms[key][word] += 1
            shape = "a" if word.islower() else "A" if word.isupper() else "T" if word.istitle() else "C"
            nearby["@"][shape] += 1
            for cue in cues(line, match):
                nearby[key+":"+cue][word] += 1
                nearby["@"+cue][shape] += 1
    for doc, text in mdn_documents():
        if document_split("mdn", doc) == "mdn":
            for word in WORD.findall(text):
                if 2 <= len(word) <= 22 and word.isalpha():
                    identifiers[word.lower()][word] += 1

    terms = {}
    for key, freq in identifiers.items():
        spelling, count = freq.most_common(1)[0]
        uses = forms[key].total() if key in forms else 0
        new = key not in english and (uses or (len(key) >= 4 and count >= 2))
        if new or (key in english and (uses > 1 or count >= 6)):
            terms[key] = [uses, count, spelling]
    for key, freq in forms.items():
        if len(key) == 1:
            terms[key] = [freq.total(), 0, freq.most_common(1)[0][0]]

    # Keep spelling counts separate from general word frequency. An identifier
    # in source code is reliable evidence of case, not of use in Chinese prose.
    variants = {}
    for key in sorted(forms.keys() | identifiers.keys()):
        prose, code = forms[key], identifiers[key]
        choices = set(prose) | {w for w, n in code.items() if n >= 2}
        if not choices or (len(choices) == 1 and
                           (key not in english or english[key][0] in choices)):
            continue
        variants[key] = [(word, prose[word], code[word]) for word in sorted(choices)]
    clues = {key: counts for key, counts in nearby.items() if useful_clue(key, counts, variants)}
    return dict(terms=terms, forms=variants, clues=clues)
