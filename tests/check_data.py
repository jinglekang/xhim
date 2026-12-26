from pathlib import Path
import json
import re
import sys
import numpy as np
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"training"))
from paths import MODEL, PROCESSED
from dictionaries import (ANNOTATIONS, BASE, MIXED, PROFILES, entries, load_dictionary,
                          frequent_words, held_out, merge, sample_domains)
from contexts import CASES, EVAL, TRAIN, MIN_SUPPORT, readings
from flypy import encode,syllable
from adapt_terms import dictionary_examples, examples
from prepare import document_split
from rank import ending_scores
from train import reverse_tokens
from train_cloze import competitors


def check_reverse_context():
    # English tokens are reversed as units, with no context leaking across clauses.
    sample = np.array([0]*4 + [8, 2, 9] + [0]*4 + [11, 15], dtype=np.int32)
    result = reverse_tokens(sample)
    assert result.tolist() == [0]*4 + [15, 11] + [0]*4 + [9, 2, 8]
    assert result.dtype == sample.dtype


def check_endings():
    assert ending_scores([]) == {}
    # Discard initials, isolated letters, sparse endings and ordinary
    # characters that occur at many interior positions too.
    assert not ending_scores(["快走啦"] * 23 + ["啦"] * 100)
    assert "啦" not in ending_scores(["大家啦"] * 24 + ["快啦走"] * 5)
    sample = ["试试吧"] * 24 + ["呀呀"] * 23 + ["呀呀X"] * 20
    sample += ["哦一起走"] * 50 + ["把它拿过来"] * 50
    scores = ending_scores(sample)
    assert 0 < scores["吧"] <= 5
    assert not {"把", "试", "呀", "哦", "X"} & scores.keys()


def check_cloze():
    vocab = ["<s>", "行", "形", "航", "人"]
    readings = {"xk": [["行", 3], ["形", 2], ["型", 1]],
                "hh": [["行", 3], ["航", 1]], "rf": [["人", 2]],
                "hhrf": [["行人", 4]]}
    groups = competitors(vocab, readings)
    # Union both readings for 行. Do not transitively merge 形 with 航.
    assert groups.tolist() == [[0, 0, 0], [1, 2, 3], [2, 1, 0], [3, 1, 0], [0, 0, 0]]


def check_daily():
    cases = json.loads(Path(__file__).with_name("daily.json").read_text(encoding="utf8"))
    assert {k: len(rows) for k, rows in cases.items()} == {
        "chat": 40, "office": 40, "online": 40, "punctuation": 30, "typo": 60,
        "mixChat": 20, "mixOffice": 20, "mixCode": 20, "mixMany": 20, "mixDigits": 20,
        "literal": 20, "mixGuard": 20, "mixBoundary": 20, "collision": 20}
    seen = set()
    codes = set()
    punctuation = {"，": ",", "。": ".", "\n": "\n"}
    for group, rows in cases.items():
        for keys, goal in rows:
            assert goal.casefold() not in seen and keys.isascii() and keys
            seen.add(goal.casefold())
            assert keys not in codes, (group, keys)
            codes.add(keys)
            expected = "".join(punctuation.get(p) or encode(p) for p in re.split("([，。\\n])", goal))
            assert keys == expected, (group, goal)
            if group == "typo":
                assert keys.isalpha() and keys.islower() and len(keys) == 2*len(goal)
    for mark in punctuation:
        assert sum(mark in goal for _, goal in cases["punctuation"]) == 10


check_endings()
check_reverse_context()
check_cloze()
check_daily()

for py,key in {"a":"aa","ang":"ah","an":"an","er":"er","eng":"eg","ai":"ai","e":"ee","xiao":"xn",
               "shi":"ui","shuang":"ul","liu":"lq","xiong":"xs","nv":"nv","lüe":"lt","zhui":"vv",
               "chong":"is","xue":"xt","qiu":"qq","cuo":"co","cou":"cz"}.items():
    assert syllable(py)==key, py
assert not syllable("shiang")
assert encode("小鹤双拼")=="xnheulpb"
assert encode("用Git提交")=="ysgittijn"
assert encode("AI大模型")=="aidamoxk"
assert encode("银行")=="ybhh"
assert encode("重庆")=="isqk"
def check_split(split,groups,n):
    rows=json.loads((PROCESSED/(split+"_keys.json")).read_text(encoding="utf8"))
    assert set(rows)==set(groups),split
    for group,items in rows.items():
        assert len(items)==n,(split,group,len(items))
        assert all(keys==encode(text) for keys,text in items),(split,group,"encoding")
    return rows

dev=check_split("dev",["chinese","mix"],400)
rows=check_split("test",["talk","mix","mdn","wiki"],500)
test={text.casefold() for group in rows.values() for keys,text in group}
assert len(test)==2000
assert test.isdisjoint(t.casefold() for group in dev.values() for _,t in group)
documents=json.loads((PROCESSED/"test.json").read_text(encoding="utf8"))
assert set(documents)==set(rows)
for group,samples in documents.items():
    assert [s[0] for s in samples]==[t for _,t in rows[group]]
    assert all(document_split(domain,key)=="test" for _,domain,key in samples),group
assert not any(s.casefold() in test for s in examples()),"term adaptation"
for split in "talk extra mdn wiki dev".split():
    with (PROCESSED/(split+".txt")).open(encoding="utf8") as f:
        assert not any(line.strip().replace(" ","").casefold() in test for line in f),split
print("Layout and case-insensitive held-out checks passed")

def check_words():
    # The explicit reading must win over a context-free character conversion.
    probe = ["银行\tyín háng\t500", "词库\tcí kù\t200", "未标\twèi biāo",
             "测试\tcè shì\t1234", "少音\tshǎo\t300", "错音\tbad yīn\t600"]
    assert list(entries(probe, {"测试"})) == [
        ("银行", ("yb", "hh"), 500), ("词库", ("ci", "ku"), 200)]
    assert not list(entries(["无音\t1234", "无效\twu xiao\t-5"], set()))
    assert merge({BASE: 500, "duoyin.dict.yaml": 200}) == 500
    assert merge({"essay.txt": 800, "ice-base.dict.yaml": 700, "THUOCL_IT.txt": 600}) == 800
    assert merge({BASE: 500, "essay.txt": 800}) == 925
    data, report = load_dictionary()
    assert set(report["by_source"]) == set(PROFILES)
    assert set(report["mixed_by_source"]) == set(MIXED)
    assert all(report["stats"][name] > 0 for name in ANNOTATIONS)
    assert report["stats"]["merged"] > 0 and report["stats"]["multiple_readings"] > 0
    words, mixed = data["words"], data["mixed"]
    lex = json.loads((MODEL / "lexicon.json").read_text(encoding="utf8"))
    cn = lex["cn"]
    valid = {k + w for k, rows in cn.items() if len(k) == 2 for w, _ in rows}
    pairs = set()
    for word, keys, freq, sources in words:
        assert 2 <= len(word) <= 4 and len(keys) == 2 * len(word)
        assert freq > 0 and sources and sources == sorted(set(sources))
        assert all(keys[2*i:2*i+2]+c in valid for i,c in enumerate(word))
        pairs.add((keys, word))
    assert len(pairs) == len(words) == report["pairs"]
    assert {("icyh", "朝阳"), ("vcyh", "朝阳")} <= pairs
    vocab = set(json.loads((PROCESSED / "counts.json").read_text(encoding="utf8"))["vocab"])
    assert len({term.casefold() for term in mixed}) == len(mixed) == report["mixed"]
    for term in mixed:
        token = re.fullmatch("[一-鿿]*([a-z]{2,})[一-鿿]+", term.casefold())[1]
        assert token in vocab and token in lex["en"] and encode(term)
    assert dictionary_examples(["IP地址", "IP协议", "IP电话", "CD机", "CD播放器"]) == (
        ["IP地址", "IP协议", "IP电话"], {"ip": 3})
    trained, support = dictionary_examples(mixed)
    assert sum(support.values()) == len(trained)
    assert {src for term in trained for src in mixed[term]} == set(MIXED)
    frequent = json.loads((PROCESSED / "frequent_keys.json").read_text(encoding="utf8"))
    assert len({word for _, word in frequent}) == len(frequent) == 10000
    assert all(re.fullmatch("[a-z]{4}", keys) and len(word) == 2 for keys, word in frequent)
    assert frequent == frequent_words(held_out())
    samples = json.loads((PROCESSED / "word_keys.json").read_text(encoding="utf8"))
    assert set(samples) == {"word2", "word3", "word4"}
    for rows in samples.values():
        assert len({w for _, w in rows}) == len(rows) == 500
        assert all((k,w) in pairs and all(w != s for s, _ in cn.get(k, ())) for k,w in rows)
    domains = json.loads((PROCESSED / "domain_keys.json").read_text(encoding="utf8"))
    assert set(domains) == {"basic","name","place","tech","polyphonic","mixed"}
    assert len({tuple(row) for rows in domains.values() for row in rows}) == 1800
    assert {g: list(map(tuple, rows)) for g, rows in domains.items()} == sample_domains(words, mixed, cn)
    print("Word readings, mixed terms, source coverage and dictionary training splits passed")

check_words()

def check_contexts():
    cases = json.loads(CASES.read_text(encoding="utf8"))
    checks = json.loads(EVAL.read_text(encoding="utf8"))
    training = json.loads(TRAIN.read_text(encoding="utf8"))
    codes = readings()
    assert set(checks) == {"pairs", "phrases", "joined", "dialog"}
    assert len(checks["dialog"]) == 300
    for name, rows in cases.items():
        assert checks[name] == [[ctx, encode(w), w] for ctx, w in rows]
    assert checks["joined"] == [["", encode(ctx)+k, ctx+w] for ctx, k, w in checks["pairs"]]
    for group in ("pairs", "dialog"):
        rows = checks[group]
        assert len(rows) % 2 == 0
        for (a, k, x), (b, other, y) in zip(rows[::2], rows[1::2]):
            assert a != b and k == other and x != y
            assert len(k) == 4 and k == encode(x) == encode(y)
    held = {(ctx+w)[:-2][-4:] for rows in checks.values() for ctx, _, w in rows}
    blocked = held_out()
    blocked.update(line.strip().replace(" ", "").casefold()
                   for line in (PROCESSED / "dev.txt").read_text(encoding="utf8").splitlines())
    assert training
    for key, group in training.items():
        assert len(group) >= 2
        for word, left in group.items():
            assert codes[word] == key and len(left) >= MIN_SUPPORT
            assert held.isdisjoint(left)
            assert all(0 < len(c) <= 4 and n > 0 and c+word not in blocked for c, n in left.items())
    print("Homophone readings, paired examples and held-out context windows passed")

check_contexts()
