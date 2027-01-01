"""Learn extra English names and their immediate Han neighbors from training text."""
from collections import Counter, defaultdict
import math
import re


TOKEN = re.compile(rb"(?<![A-Za-z0-9])[a-zA-Z]{1,24}(?![A-Za-z0-9])")
HAN = re.compile(r"[一-鿿]{2}")


def _tokens(path):
    # Process line-aligned blocks. A sentence boundary is never a neighbor.
    with path.open("rb") as stream:
        while data := stream.read(4 << 20):
            data += stream.readline()
            for match in TOKEN.finditer(data):
                start, end = match.span()
                left = data[max(0, start - 9):start].rstrip(b" \t")[-6:]
                right = data[end:end + 9].lstrip(b" \t")[:6]
                yield (match[0].decode("ascii"), left.decode("utf8", "ignore"),
                       right.decode("utf8", "ignore"))


def _extend(lex, spellings):
    extra = {}
    for key in sorted(spellings):
        forms = spellings[key].most_common()
        word, n = forms[0]
        # Three letters often overlap a name plus a Chinese syllable. Only
        # consonant-only abbreviations are distinctive at this length.
        if len(key) == 3 and (not word.isupper() or re.search("[aeiou]", key)):
            continue
        if n < (5 if word.isupper() else 15 if word.istitle() else 75):
            continue
        extra[key] = [word, min(80, n)]
        others = [(alt, count) for alt, count in forms[1:] if count >= 3 and 8 * count >= n]
        if others:
            lex["variants"][key] = others
    lex["aliases"] = extra


def _bridges(lex, near, surfaces, pairs):
    links = defaultdict(dict)
    pinned = set(lex["pinned"])
    for (word, cue), n in near.items():
        if n < 4:
            continue
        key = word.lower()
        canonical = lex["en"][key][0]
        forms = [canonical, *(w for w, _ in lex["variants"].get(key, ()))]
        if word not in forms or n < 4 * sum(near[w, cue] for w in forms if word != w):
            continue
        # Require support in both directions. A common word next to another
        # common word rarely identifies an English boundary by itself.
        left, right = n / surfaces[word], n / pairs[cue]
        if left * right >= .025 or n >= 32 and right >= .01 and left >= .005:
            links[word][cue] = round(min(7.5, 3 * math.log1p(n)), 2)
        elif word == canonical and len(forms) > 1 and key not in pinned and n >= 5:
            # Only settle close case competitions for non-pinned spellings.
            links[word][cue] = .7
    lex["bridges"] = dict(links)


def enrich(lex, wiki, prose):
    """Attach mixed-only entries without changing ordinary English completions."""
    en = lex["en"]
    technical = lex["technical"]["terms"]
    spellings = defaultdict(Counter)
    near, surfaces, pairs = Counter(), Counter(), Counter()
    for encyclopedia, files in ((True, wiki), (False, prose)):
        for path in files:
            for word, left, right in _tokens(path):
                key = word.lower()
                if encyclopedia and 3 <= len(key) <= 10 and key not in en and key not in technical:
                    spellings[key][word] += 1
                if not ("一" <= left[-1:] <= "鿿" or "一" <= right[:1] <= "鿿"):
                    continue
                surfaces[word] += 1
                for span, cue in ((left, left + "_"), (right, "_" + right)):
                    if HAN.fullmatch(span):
                        pairs[cue] += 1
                        if key in en:
                            near[word, cue] += 1
    _bridges(lex, near, surfaces, pairs)
    _extend(lex, spellings)
