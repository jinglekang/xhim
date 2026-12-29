"""Learn spoken alternatives from attested readings and shared clause endings."""
from collections import Counter, defaultdict
import math
import re

from contexts import unique_readings
from dictionaries import fields, key
from prepare import CC, SPLIT


def reply_support(documents, known, blocked):
    # Each dialogue can contribute at most one context per word. Across
    # dialogues, collapse identical prompts or continuations, including IDs.
    contexts = defaultdict(set)
    for turns in documents:
        selected = {}
        for previous, reply in zip(turns, turns[1:]):
            clauses = [s.strip() for s in SPLIT.split(reply) if s.strip()]
            if not clauses or len(clauses[0]) != 2:
                continue
            word = CC.convert(clauses[0])
            if word not in known:
                continue
            complete = len(clauses) == 1
            if complete:
                prompt = [s.strip() for s in SPLIT.split(previous) if s.strip()]
                if not prompt:
                    continue
                neighbour = prompt[-1]
            else:
                neighbour = clauses[1]
            # Prefer a complete answer to a lead-in from the same dialogue.
            if word not in selected or complete and not selected[word][0]:
                context = "".join(CC.convert(neighbour).casefold().split())
                if context and context not in blocked:
                    selected[word] = complete, re.sub(r"\d+", "#", context)
        for word, context in selected.items():
            contexts[word].add(context)

    return {word: sum(1 if complete else .5 for complete, _ in distinct)
            for word, distinct in contexts.items()}


def reply_scores(documents, verified, cn, blocked):
    codes = unique_readings(cn)
    known = {s for line in verified if (s := line.strip()) in codes
             and re.fullmatch("[一-鿿]{2}", s) and s not in blocked}
    support = reply_support(documents, known, blocked)
    result = {}
    for word, n in sorted(support.items()):
        if n >= 24:
            score = min(6., math.log1p(n / 24))
            result.setdefault(codes[word], []).append((word, round(score, 3)))
    return result


def clause_endings(lines, particles):
    # A frequent closer may also occur inside a clause. Do not promote it
    # to an unconditional particle in the general ranker.
    total, last = Counter(), Counter()
    for line in lines:
        text = line.strip().replace(" ", "")
        if len(text) > 1:
            total.update(text)
            last[text[-1]] += 1
    minimum = .03 * last.total()
    return set(particles) | {c for c, n in last.items() if n >= minimum and n >= .4 * total[c]}


def phrases(lines, blocked, sizes):
    for row in fields(lines):
        if len(row) != 3 or not row[2].isdecimal():
            continue
        text, reading, n = row[0], row[1], int(row[2])
        if not n or text in blocked or len(text) not in sizes or not re.fullmatch("[一-鿿]+", text):
            continue
        keys = [key(s) for s in reading.split()]
        if len(keys) == len(text) and all(keys):
            yield text, "".join(keys), n


def shared_contexts(closed, examples):
    # Compare modifiers and endings around the same slot. A common ending
    # alone says little about whether a new word can fill that slot.
    contexts = defaultdict(set)
    total, shared = Counter(), Counter()
    for (word, code), votes in closed.items():
        base = word[1:], code[2:]
        for last in votes:
            frame = word[0], last
            contexts[base].add(frame)
            if len(word) == 2:
                total[frame] += 1
                if base in examples:
                    shared[frame] += 1
    precision = Counter({frame: n / total[frame] for frame, n in shared.items()
                         if n >= .5 * len(examples) and n >= .1 * total[frame]})
    # Require agreement of the two most specific frames. Generic modifiers
    # also occur around names and unrelated verbs.
    typical = {frame for frame, _ in precision.most_common(2)}
    return {base for base, seen in contexts.items() if len(typical) == 2 and typical <= seen}


def object_forms(prefixes, objects, talk):
    # An inflection is common in conversation and occurs predominantly
    # after several distinct objects. Keep its attested readings and closers.
    forms = defaultdict(list)
    for (suffix, keys), phrases in prefixes.items():
        if talk.get(suffix, 0) < .003:
            continue
        members = [(w, k, v) for w, k, v in phrases if w[0] in objects]
        if len({w[0] for w, _, _ in members}) < 3:
            continue
        if 2 * sum(v.total() for _, _, v in members) <= sum(v.total() for _, _, v in phrases):
            continue
        endings = set().union(*(v for _, _, v in members))
        for word, code, _ in members:
            forms[word[0], code[:2]].append((suffix, keys, endings))
    return forms


def alternatives(rows, closers, talk, wiki):
    # Seed with words especially common in conversation. Infer additional
    # interchangeable objects by sharing left neighbours across utterances.
    objects = {c for c, rate in talk.items() if rate >= .003 and rate > 20 * wiki.get(c, 0)}
    closed = defaultdict(Counter)
    bare = Counter()
    left = defaultdict(set)
    tails = defaultdict(set)
    readings = defaultdict(Counter)
    for text, code, n in rows:
        if text[-1] in objects:
            bare[text, code] = max(n, bare[text, code])
        if text[-1] not in closers:
            continue
        stem, keys = text[:-1], code[:-2]
        ending = text[-1], code[-2:]
        counts = closed[stem, keys]
        if n <= counts[ending]:
            continue
        readings[ending[0]][ending[1]] += n - counts[ending]
        counts[ending] = n
        if len(stem) == 3:
            left[stem[-1]].add((stem[:2], keys[:4]))
            tails[stem[1:], keys[2:]].add(ending)
    common = set().union(*(left[c] for c in objects))
    objects.update(c for c, contexts in left.items()
                   if len(contexts) >= 10 and len(contexts & common) > len(contexts) / 2)

    stems = Counter()
    prefixes = defaultdict(list)
    joins = defaultdict(set)
    for (word, code), votes in closed.items():
        if len(word) == 2:
            prefixes[word[1], code[2:]].append((word, code, votes))
        elif word[-1] in objects:
            stems[word, code] += votes.total()
            if (word[:2], code[:4]) in closed:
                joins[word[1:], code[2:]].add((word[0], code[:2]))
    for (word, code), n in bare.items():
        if len(joins.get((word[1:], code[2:]), ())) >= 5 and (word[:2], code[:4]) in closed:
            stems[word, code] += n

    # Extend productive constructions only to words sharing multiple
    # independent contexts. Preserve both sides of the attested reading.
    productive = set()
    for (suffix, keys), examples in joins.items():
        count = len(examples)
        if count < 20 or count < .2 * len(prefixes[suffix[0], keys[:2]]):
            continue
        productive.add((suffix[0], keys[:2]))
        related = shared_contexts(closed, examples)
        for word, code, votes in prefixes[suffix[0], keys[:2]]:
            if (word[0], code[:2]) in related:
                stems[word[0] + suffix, code[:2] + keys] += min(votes.total(), count)
        for word, code in sorted(related):
            votes = closed.get((word, code), ())
            if len(word) == 2 and len(votes) >= 5:
                stems[word + suffix, code + keys] += min(count, len(votes) * 2)

    # Both the verb and the object must recur independently in the same
    # construction. Do not displace an attested homophone by analogy.
    slots = defaultdict(list)
    for (suffix, keys), examples in joins.items():
        slot = suffix[0], keys[:2]
        if slot in productive and len(examples) >= 5:
            slots[slot].append((suffix[1], keys[2:]))
    seen = defaultdict(list)
    known = {code for _, code in stems}
    for (word, code), n in stems.items():
        if n >= 8 and (word[-1], code[-2:]) in slots.get((word[-2], code[-4:-2]), ()):
            seen[word[:-1], code[:-2]].append(n)
    for (stem, code), counts in seen.items():
        if len(counts) >= 2:
            for obj, key in slots[stem[-1], code[-2:]]:
                if code + key not in known:
                    stems[stem + obj, code + key] = min(counts)

    forms = object_forms(prefixes, objects, talk)
    main = {c: counts.most_common(1)[0][0] for c, counts in readings.items()}
    for (word, code), n in stems.items():
        yield word, code, n
        # Permit a different ending only when attested after this tail
        # or after the same prefix without the intervening object.
        endings = tails[word[-2:], code[-4:]].copy()
        endings.update(closed.get((word[:-1], code[:-2]), ()))
        for c, keys in sorted(endings):
            if main[c] == keys:
                yield word + c, code + keys, n
                if (word[-2], code[-4:-2]) in productive:
                    for suffix, suffix_keys, allowed in forms[word[-1], code[-2:]]:
                        if (c, keys) in allowed:
                            yield word + suffix + c, code + suffix_keys + keys, n


def learn(lines, blocked, closers, talk, wiki):
    options = defaultdict(Counter)
    # The training windows are a two-character word plus object and/or ending.
    rows = phrases(lines, blocked, {3, 4})
    for word, code, n in alternatives(rows, closers, talk, wiki):
        if word not in blocked and n >= 8:
            options[code][word] = max(n, options[code][word])

    # Check competing spellings separately at each boundary. A different
    # ending can reverse which homophone has the stronger direct evidence.
    direct = defaultdict(Counter)
    lines.seek(0)
    for text, code, n in phrases(lines, blocked, {len(k) // 2 for k in options}):
        if code in options:
            direct[code][text] = max(n, direct[code][text])

    result = {}
    for code, choices in options.items():
        votes = direct.get(code, choices)
        leader, peak = votes.most_common(1)[0]
        if leader not in choices:
            continue
        words = [(word, round(min(6., math.log1p(n)), 3))
                 for word, n in votes.most_common() if n >= .6 * peak and word in choices]
        result[code] = words
    return result
