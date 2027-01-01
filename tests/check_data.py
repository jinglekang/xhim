from pathlib import Path
import json
import re
import sys

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from training.corpus.contexts import CASES, EVAL, TRAIN, MIN_SUPPORT, readings
from training.corpus.dictionaries import (
    ANNOTATIONS, BASE, MIXED, PROFILES, entries, load_dictionary, frequent_words, held_out,
    merge, sample_domains,
)
from training.corpus.flypy import encode, syllable
from training.corpus.language_data import protected_text
from training.corpus.prepare import document_split, finalize_training, sentence_key, tokenize
from training.deployment.export import deployment_rows, select_rows
from training.deployment.index import augment, calibrate_spoken, index_phrases
from training.paths import PROCESSED, TEST_CASES
from training.recall.adapt_terms import dictionary_examples, examples
from training.recall.grams import mark, associations, conversation_phrases, linked, ROW
from training.recall.rank import ending_scores
from training.recall.words import reading_support


def check_associations():
    def key(word):
        return int.from_bytes(word.encode("utf-16-be"), "big")

    table = np.zeros(19, dtype=np.uint8)
    mark(table, np.array([key("语气词"), key("联合开发")], dtype=np.uint64))
    assert table.tolist() == [4, 2, 32, 1, 0, 3, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0]

    # The two windows have equal counts. Only the one with uncommon
    # neighbors is more likely than the overlapping pairs predict.
    pairs = {"甲乙": 20, "乙丙": 20, "丁乙": 200, "乙戊": 200}
    triples = {"甲乙丙": 5, "丁乙戊": 5}
    levels = [np.array(sorted((key(k), v) for k, v in data.items()), dtype=ROW)
              for data in (pairs, triples)]
    roots = np.zeros(65536, dtype=np.uint32)
    roots[ord("乙")] = 1000
    selected = associations(levels, roots, 3)
    assert selected.tolist() == [key("甲乙丙")]
    quads = np.array([key(w) for w in ("甲乙丙丁", "丁甲乙丙", "丁乙戊己")], dtype=np.uint64)
    assert linked(quads, selected).tolist() == [True, True, False]
    assert not linked(quads, selected[:0]).any()

    triples = {"甲乙丙": 10, "乙丙丁": 12, "丙丁戊": 500}
    quads = {"甲乙丙丁": 5, "乙丙丁戊": 5}
    contexts, phrases = [np.array(sorted((key(k), v) for k, v in data.items()), dtype=ROW)
                         for data in (triples, quads)]
    selected = phrases[conversation_phrases(contexts, phrases)]
    assert selected["key"].tolist() == [key("甲乙丙丁")]


def check_deployment_rows():
    vocab = ["<s>", "<unk>", "<en>", "<num>", "一", "two", "三", "ai"]
    groups = {2: [("一行", ("yi", "hh"), 5000), ("行三", ("xk", "sj"), 200),
                  ("行一", ("hh", "yi"), 100)]}
    support = reading_support(groups)
    assert support == {"yi一": 5000, "hh行": 5000, "xk行": 200, "sj三": 200}
    labels = sorted(support)
    ids, words = deployment_rows(vocab, labels, [], [support[r] for r in labels])
    assert [vocab[i] for i in ids] == vocab[:5] + ["三", "two", "ai"]
    assert [labels[i] for i in words] == ["hh行", "sj三", "yi一"]
    vocab += [f"term{i}" for i in range(400)] + ["nginx", "unused"]
    ids, _ = deployment_rows(vocab, [], ["nginx"], [])
    assert ids[-1] == len(vocab) - 2 and len(vocab) - 1 not in ids
    blocks = np.arange(4*3*2).reshape(4, 3, 2)
    actual = select_rows(blocks.reshape(-1, 2), 3, [2, 0])
    assert np.array_equal(actual.reshape(4, 2, 2), blocks[:, [2, 0]])


def check_direct_words():
    words = [
        ("工单", "gsdj", 8000, [BASE]),
        ("供单", "gsdj", 1000, [BASE]),
        ("共担", "gsdj", 4000, [BASE]),
        ("朝阳", "vcyh", 5000, ["other"]),
        ("朝阳", "icyh", 5000, ["other"]),
        ("不在线", "buzdxm", 15000, ["other"]),
        ("训练", "xylm", 5000, ["other"]),
        ("词表", "cibn", 2000, [BASE, "essay.txt"]),
        ("词典", "cidm", 2000, ["ice-base.dict.yaml", "essay.txt", "THUOCL_IT.txt"]),
    ]
    source = ["朝阳\tzhāo yáng\t80", "不在线\tbú zài xiàn\t392"]
    counts = {w: (0, 0, 0) for w, *_ in words}
    counts["共担"] = (0, 100, 0)
    counts["词表"] = counts["词典"] = (300, 0, 0)
    source.append("词典\tcí diǎn\t10")
    cn = {"gsdj": [["共担", 16.]], "gs": [["公", 2.]]}
    augment(cn, words, counts, source, {}, {})
    assert set(cn) == {"gsdj", "gs", "vcyh", "buzdxm", "cibn"}
    assert cn["gs"] == [["公", 2.]]
    assert [word for word, _ in cn["gsdj"]] == ["共担", "工单"]
    assert cn["gsdj"][0][1] < 16.
    assert cn["vcyh"][0][0] == "朝阳" and cn["buzdxm"][0][0] == "不在线"

    # The search only sees eight whole words. Never push an existing word out.
    crowded = {"gsdj": [[w, 16.] for w in ("工单", "公单", "共担", "公担", "共丹", "攻单", "供弹")]}
    extra = [("供单", "gsdj", 4000, [BASE]), ("工丹", "gsdj", 8000, [BASE])]
    augment(crowded, extra, {w: (0, 1, 0) for w, *_ in extra}, [], {}, {})
    assert len(crowded["gsdj"]) == 8 and crowded["gsdj"][0][0] == "工丹"
    assert "供单" not in dict(crowded["gsdj"])
    guarded = {"site": [["斯特", 14.]], "hvfu": [["恢复", 9.], ["回复", 12.]]}
    signals = [("斯特", "site", 20000, [BASE]), ("回复", "hvfu", 20000, [BASE]),
               ("好呀", "hcya", 20000, [BASE])]
    augment(guarded, signals, {w: (0, 5000, 0) for w, *_ in signals}, [], {"site"}, {"呀"})
    assert guarded == {"site": [["斯特", 14.]], "hvfu": [["恢复", 9.], ["回复", 12.]]}
    prefix = {"qici": [["其次", 10.]], "ui": [["是", 5.], ["时", 6.]]}
    triples = [("其次是", "qiciui", 18000, [BASE]), ("其次时", "qiciui", 14000, [BASE])]
    augment(prefix, triples, {w: (0, 0, 0) for w, *_ in triples}, [], {}, {})
    assert list(dict(prefix["qiciui"])) == ["其次时"]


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


def check_phrase_index():
    line = "万事开头难\twàn shì kāi tóu nán\t10"
    long_line = "恰似一江春水向东流\tqià sì yī jiāng chūn shuǐ xiàng dōng liú\t10"
    repeated = "尝试尝试\tcháng shì cháng shì\t99"
    bad = "无效的读音\twú xiào\t40"
    other = "无风不起浪\twú fēng bù qǐ làng\t10"
    absent = "五十步笑百步\twǔ shí bù xiào bǎi bù\t10"
    source = [line, line, long_line, repeated, bad, other, absent]
    evidence = [line, long_line, bad, other]
    cn = {}
    pairs = [("尝试", "ihui", 500, [])]
    index_phrases(cn, source, evidence, pairs, {"无风不起浪"})
    assert {k: [r[0] for r in v] for k, v in cn.items()} == {
        "wjuikdtznj": ["万事开头难"], "qxsiyijliyuvxldslq": ["恰似一江春水向东流"],
        "ihuiihui": ["尝试尝试"]}
    assert all(len(k) == len(v[0][0])*2 for k, v in cn.items())
    # Require two sources for an AA spelling, including independent nasal aliases.
    cn = {"en": [["嗯", 8.]], "eg": [["嗯", 8.]], "aa": [["啊", 7.]]}
    examples = ["嗯嗯\tǹg ǹg\t1400", "啊啊\ta a\t1000", "呵呵\the he\t1000"]
    marked = ["嗯嗯\ten en\t9999", "呵呵\the he\t9999"]
    index_phrases(cn, examples, marked, [], set())
    assert cn["enen"] == cn["egeg"] and cn["enen"][0][0] == "嗯嗯"
    assert "aaaa" not in cn and "hehe" not in cn
    cn = {"en": [["嗯", 8.]], "enen": [["恩恩", 12.]]}
    index_phrases(cn, examples, marked, [], set())
    assert cn["enen"] == [["恩恩", 12.]] and "egeg" not in cn
    cn = {"en": [["嗯", 8.]], "eg": [["嗯", 8.]]}
    index_phrases(cn, examples, marked, [], {"嗯嗯"})
    assert "enen" not in cn and "egeg" not in cn
    # Preserve existing entries, including all eight slots on a full key.
    full = [["甲乙丙丁" + chr(i), 20.] for i in range(0x4e00, 0x4e08)]
    original = {"wjuikdtznj": full.copy()}
    index_phrases(original, [line, repeated], evidence, [], set())
    assert original == {"wjuikdtznj": full}


def check_english_neighbors():
    from tempfile import TemporaryDirectory
    from training.deployment.english_neighbors import enrich

    lex = {"en": {"docs": ["Docs", 40]}, "variants": {}, "pinned": [],
           "technical": {"terms": {"notes": [2, 4, "Notes"]}}}
    with TemporaryDirectory() as directory:
        source = Path(directory) / "mixed.txt"
        source.write_text(("HZT资料\n只有abc\n数据Notes\n最新Docs页面\n" * 8)
                          + "本地Docs\n说明测试\n" * 16, encoding="utf8")
        enrich(lex, [source], [])
    assert lex["aliases"] == {"hzt": ["HZT", 8]}
    assert lex["bridges"]["Docs"]["_页面"] > 0
    assert "_说明" not in lex["bridges"]["Docs"]
    assert set(lex["en"]) == {"docs"}


def check_collocations():
    from training.recall.collocations import phrases, support

    lines = ["甲乙丙\ta b c\t90", "甲乙丙\ta b c\t50", "乙丙丁\tb c d\t60",
             "丁戊己\td e f\t0", "A乙丙\ta b c\t99"]
    assert phrases(lines, {"乙丙丁"}) == {"甲乙丙": 90}

    # Only the longer expression was seen next to the held-out pair.
    pairs = {f"ab{chr(97+i//26)}{chr(97+i%26)}": chr(0x4e10+i)+"丁" for i in range(80)}
    cn = {code: [(pair, 9)] for code, pair in pairs.items()}
    cn.update({"jx": [("甲", 12)], "yibk": [("乙丙", 8)]})
    def estimate(suffix, n=40, blocked=None, talk=.01):
        def join(word, pair):
            return pair+word if suffix else word+pair
        counts = {join("甲", p): 500 for p in list(pairs.values())[:n]}
        counts.update({join("乙丙", p): 600 for p in pairs.values()})
        return support(counts, cn, blocked or {}, {"甲": talk}, {"甲": .001})

    code = list(pairs)[-1]
    assert estimate(False)["jx"+code][0][:2] == ("甲"+pairs[code], 1)
    assert estimate(True)[code+"jx"][0][:2] == (pairs[code]+"甲", 2)
    assert not estimate(False, n=39)
    assert not estimate(False, talk=.001)
    cn["jx"].append(("加", 8))
    assert not estimate(True, blocked={"加": 4.})
    assert estimate(False, blocked={"加": 4.})


def check_daily():
    cases = json.loads((TEST_CASES / "daily.json").read_text(encoding="utf8"))
    assert {k: len(rows) for k, rows in cases.items()} == {
        "chat": 40, "office": 40, "online": 40, "punctuation": 30, "typo": 60,
        "mixChat": 20, "mixOffice": 20, "mixCode": 20, "mixMany": 20, "mixDigits": 20,
        "literal": 20, "mixGuard": 20, "mixBoundary": 20, "collision": 20, "continuation": 20,
        "spoken": 60, "spokenGuard": 40, "spokenFollow": 20, "spokenContrast": 20,
        "verse5": 24, "verse7": 24, "proverb": 20, "verseFollow": 12,
        "phraseContext": 10, "phraseGuard": 15, "verseCi": 20,
        "pairFinance": 25, "pairWork": 25, "pairReading": 25, "pairGuard": 25}
    seen = set()
    codes = set()
    blocked = protected_text()
    punctuation = {"，": ",", "。": ".", "\n": "\n"}
    for group, rows in cases.items():
        for keys, goal in rows:
            assert sentence_key(goal) in blocked, (group, keys)
            assert goal.casefold() not in seen and keys.isascii() and keys
            seen.add(goal.casefold())
            assert keys not in codes, (group, keys)
            codes.add(keys)
            expected = "".join(punctuation.get(p) or encode(p) for p in re.split("([，。\\n])", goal))
            if group.startswith("pair"):
                assert len(goal) == 4 and len(keys) == 8 and keys.isalpha() and keys.islower()
            if group.startswith("verse") or group == "pairReading":
                # Context-sensitive readings may differ from the phrase segmenter's
                # default. Validate every supplied syllable and separator.
                from pypinyin import Style, pinyin
                pos = 0
                for ch in goal:
                    readings = [punctuation[ch]] if ch in punctuation else [
                        syllable(py) for py in pinyin(ch, style=Style.NORMAL, heteronym=True)[0]]
                    end = pos + (1 if ch in punctuation else 2)
                    assert keys[pos:end] in readings, (group, goal, ch, keys[pos:end])
                    pos = end
                assert pos == len(keys)
            else:
                assert keys == expected, (group, goal)
            if group == "typo":
                assert keys.isalpha() and keys.islower() and len(keys) == 2*len(goal)
    for mark in punctuation:
        assert sum(mark in goal for _, goal in cases["punctuation"]) == 10


def check_colloquial():
    cases = json.loads((TEST_CASES / "colloquial.json").read_text(encoding="utf8"))
    daily = json.loads((TEST_CASES / "daily.json").read_text(encoding="utf8"))
    daily_goals = {g.casefold() for rows in daily.values() for _, g in rows}
    daily_keys = {k for rows in daily.values() for k, _ in rows}
    seen = set()
    codes = set()
    for group, rows in cases.items():
        assert rows, group
        for keys, goal in rows:
            assert keys.isascii() and keys.isalpha() and keys.islower()
            assert keys == encode(goal), (group, goal, keys)
            assert goal.casefold() not in seen and goal.casefold() not in daily_goals, (group, goal)
            assert keys not in codes and keys not in daily_keys, (group, keys)
            seen.add(goal.casefold())
            codes.add(keys)


def check_spoken_calibration():
    cn = {
        "ua": [["沙", 8.2], ["啥", 11.8]],
        "za": [["杂", 8.7], ["咋", 13.3], ["咱", 15.7]],
        "zj": [["咱", 9.0]],
        "de": [["的", 3.5]],
        "uiui": [["实施", 8.7], ["试试", 11.5]],
        "dzhv": [["都会", 12.0]],
        "duhv": [["都会", 12.0]],
        "site": [["斯特", 14.0]],
    }
    words = [
        ("试试", "uiui", 60000, [BASE]),
        ("啥时候", "uauihz", 7000, [BASE, "essay.txt"]),
        ("都会", "dzhv", 90000, [BASE]),
        ("都会", "duhv", 10000, [BASE]),
        ("斯特", "site", 20000, [BASE]),
        ("好呀", "hcya", 20000, [BASE]),
    ]
    spoken = {
        "total_han": 1_000_000,
        "chars": {"的": 40000, "啥": 1500, "咋": 600, "咱": 8000},
        "words": {"试试": 2500, "啥时候": 2000, "都会": 3000, "斯特": 5000, "好呀": 5000},
    }
    calibrate_spoken(cn, words, spoken, {"site"}, {"呀"})
    # Primary readings receive spoken boosts; secondary reading 咱 under za stays unchanged.
    assert dict(cn["ua"])["啥"] < 11.8
    assert dict(cn["za"])["咋"] < 13.3
    assert dict(cn["za"])["咱"] == 15.7
    assert dict(cn["zj"])["咱"] < 9.0
    # Attested spoken words are calibrated or added without overriding English or final particles.
    assert dict(cn["uiui"])["试试"] < 11.5
    assert "啥时候" in dict(cn["uauihz"])
    # Polyphonic words split spoken mass proportionally instead of duplicating it onto rare readings.
    assert dict(cn["dzhv"])["都会"] < dict(cn["duhv"])["都会"]
    assert cn["site"] == [["斯特", 14.0]]
    assert "hcya" not in cn


check_endings()
check_deployment_rows()
check_direct_words()
check_spoken_calibration()
check_associations()
check_phrase_index()
check_collocations()
check_english_neighbors()
check_daily()
check_colloquial()

for py,key in {"a":"aa","ang":"ah","an":"an","er":"er","eng":"eg","ai":"ai","e":"ee","xiao":"xn",
               "shi":"ui","shuang":"ul","liu":"lq","xiong":"xs","nv":"nv","lüe":"lt","zhui":"vv",
               "chong":"is","xue":"xt","qiu":"qq","cuo":"co","cou":"cz"}.items():
    assert syllable(py)==key, py
assert not syllable("shiang")
assert not syllable("h")
assert syllable("n")==syllable("en")=="en"
assert syllable("ng")==syllable("eng")=="eg"
assert encode("嗯")=="en" and encode("嗯嗯")=="enen"
assert encode("嗯哼")=="enhg" and encode("能")=="ng"
assert encode("小鹤双拼")=="xnheulpb"
assert encode("用Git提交")=="ysgittijn"
assert encode("AI大模型")=="aidamoxk"
assert encode("银行")=="ybhh"
assert encode("重庆")=="isqk"
def check_training_collisions():
    from tempfile import TemporaryDirectory

    with TemporaryDirectory() as folder:
        data = Path(folder)
        lines = {"talk": ["用Git提交", "用Git提交"], "extra": ["去上班"] * 9,
                 "mdn": ["用 GIT 提交", "学习Git"], "wiki": ["去 上班", "学会骑车"]}
        counts = {name: sum(map(len, rows)) for name, rows in lines.items()}
        for name, rows in lines.items():
            (data / f"{name}.txt").write_text("\n".join(rows) + "\n", encoding="utf8")
        dev = "用\tgit提交\n"
        test = json.dumps({"talk": [["去上班", "talk", "fixture"]]})
        (data / "dev.txt").write_text(dev, encoding="utf8")
        (data / "test.json").write_text(test, encoding="utf8")
        finalize_training(data, counts)
        assert (data / "dev.txt").read_text(encoding="utf8") == dev
        assert (data / "test.json").read_text(encoding="utf8") == test
        assert counts == {"talk": 0, "extra": 0, "mdn": 5, "wiki": 4}
        info = json.loads((data / "counts.json").read_text(encoding="utf8"))
        # The excluded sentences would otherwise change every retained token ID.
        assert info["vocab"][4:] == list("去上班用提交学习会骑车") + ["git"]
        assert dict(info["zh"]) == {"学": 4, "习": 3, "会": 1, "骑": 1, "车": 1}
        assert info["en"] == [["git", 3, [["Git", 3]]]]
        sizes = tokenize(data)
        assert sizes["talk"] == sizes["extra"] == 0
        assert np.fromfile(data / "mdn.bin", dtype="<u2").tolist() == [0, 0, 0, 0, 10, 11, 15]


check_training_collisions()


def check_split(split,groups,n):
    rows=json.loads((PROCESSED/(split+"_keys.json")).read_text(encoding="utf8"))
    assert set(rows)==set(groups),split
    for group,items in rows.items():
        assert len(items)==n,(split,group,len(items))
        assert all(keys==encode(text) for keys,text in items),(split,group,"encoding")
    return rows

dev=check_split("dev",["chinese","mix"],400)
rows=check_split("test",["talk","mix","mdn","wiki"],500)
test={sentence_key(text) for group in rows.values() for keys,text in group}
assert len(test)==2000
with (PROCESSED / "dev.txt").open(encoding="utf8") as f:
    validation = set(map(sentence_key, f))
assert all(sentence_key(t) in validation for group in dev.values() for _,t in group)
assert test.isdisjoint(validation)
documents=json.loads((PROCESSED/"test.json").read_text(encoding="utf8"))
assert set(documents)==set(rows)
for group,samples in documents.items():
    assert [s[0] for s in samples]==[t for _,t in rows[group]]
    assert all(document_split(domain,key)=="test" for _,domain,key in samples),group
held = test | validation
assert not any(sentence_key(s) in held for s in examples()),"term adaptation"
for split in "talk extra mdn wiki".split():
    with (PROCESSED/(split+".txt")).open(encoding="utf8") as f:
        assert not any(sentence_key(line) in held for line in f),split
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
    lex = json.loads((PROCESSED / "lexicon.json").read_text(encoding="utf8"))
    cn = lex["cn"]
    valid = {k + w for k, rows in cn.items() if len(k) == 2 for w, _ in rows}
    assert {"en嗯", "eg嗯", "en恩", "ng能"} <= valid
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
    blocked.update(sentence_key(line)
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


def check_training_units():
    import unittest
    suite = unittest.defaultTestLoader.discover(str(Path(__file__).parent), pattern="test_*.py")
    if not unittest.TextTestRunner().run(suite).wasSuccessful():
        raise RuntimeError("Training unit tests failed")


check_training_units()
