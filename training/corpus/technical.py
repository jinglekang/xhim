"""Technical identifiers and spelling evidence from the training partition."""
from collections import Counter, defaultdict
import re

from training.corpus.prepare import document_split, mdn_documents
from training.paths import PROCESSED

WORD = re.compile("[a-zA-Z][a-zA-Z0-9]*")


def technical(english):
    forms = defaultdict(Counter)
    identifiers = defaultdict(Counter)
    for line in (PROCESSED / "mdn.txt").read_text(encoding="utf8").splitlines():
        for match in WORD.finditer(line):
            word = match[0]
            key = word.lower()
            forms[key][word] += 1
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

    return dict(terms=terms)
