from pathlib import Path
import json
import re
import sys
import numpy as np
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"training"))
from paths import PROCESSED
from dictionaries import (ANNOTATIONS, BASE, MIXED, PROFILES, entries, load_dictionary,
                          frequent_words, held_out, merge, sample_domains)
from contexts import CASES, EVAL, TRAIN, MIN_SUPPORT, readings
from flypy import encode,syllable
from adapt_terms import dictionary_examples, examples
from prepare import document_split, finalize_training, sentence_key, tokenize
from rank import ending_scores
from export import deployment_rows, select_rows
from recall import augment, index_phrases
from train_words import reading_support
from technical import useful_clue
from train_grams import mark, associations, conversation_phrases, linked, ROW


def check_spelling_clues():
    from collections import Counter

    forms = {"api": [("API", 95, 0), ("api", 5, 4)]}
    assert not useful_clue("api:0用", Counter(API=18), forms)
    assert not useful_clue("api:0用", Counter(api=2), forms)
    assert useful_clue("api:0用", Counter(api=3), forms)
    assert useful_clue("api:0用", Counter(api=5, API=2), forms)
    assert not useful_clue("@0用", Counter(A=3), forms)
    assert useful_clue("@0用", Counter(A=7, a=3), forms)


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


def check_reply_scores():
    from dialogue import reply_scores, reply_support

    # Repeating one document, prompt or numbered template cannot earn a boost.
    prompts = [["进度如何？", "好的！", "还要多久", "好的，马上办。"],
               ["换个问题，进度如何?", "好的。"]]
    templates = [[f"第{i}项呢", f"好的，处理工单{i}。"] for i in range(100)]
    assert reply_support((prompts + templates) * 3, {"好的"}, set()) == {"好的": 1.5}
    assert reply_support([["好的", "他说，好的", "好的呀", "回答是好的"]], {"好的"}, set()) == {}
    assert reply_support([["丢了吗", "好的"], ["丟了嗎", "好的"]], {"好的"}, set()) == {"好的": 1}
    assert reply_support([["要改吗", "好的，稍等", "完成了吗", "好的"]], {"好的"}, set()) == {"好的": 1}

    assert reply_support([["编号 AB12", "好的"], ["編號ab 34", "好的"]], {"好的"}, set()) == {"好的": 1}
    assert reply_support([["甲", "好的"], ["乙", "好的，甲"]], {"好的"}, {"甲"}) == {}

    cn = {"hcde": [("好的", 6.)], "uide": [("是的", 4.)]}
    verified = ["好的", "是的", "是的"]
    # Equal support from 24 different prompts or 48 different continuations.
    contexts = [a + b for a in "东西南北" for b in "甲乙丙丁戊己庚辛壬癸子丑"]
    documents = [[f"请看{key}", "好的"] for key in contexts[:24]]
    documents += [["确定吗", f"是的，我看过{key}"] for key in contexts]
    expected = {"hcde": [("好的", .693)], "uide": [("是的", .693)]}
    assert reply_scores(documents, verified, cn, set()) == expected
    assert reply_scores(reversed(documents * 3), verified, cn, set()) == expected
    assert reply_scores(documents[1:-1], verified, cn, set()) == {}
    assert reply_scores([[key, "OK"] for key in contexts], ["OK"], {"ookk": [("OK", 1.)]}, set()) == {}
    assert reply_scores(documents, ["好的"], cn, {"好的"}) == {}
    assert reply_scores(documents, verified, {**cn, "hcdi": [("好的", 4.)]}, {"是的"}) == {}


def check_dialogue():
    from io import StringIO
    from collections import Counter
    from dialogue import clause_endings, learn, object_forms

    closers = clause_endings(["来了", "走了", "走了吗"], {"啦"})
    assert closers == {"了", "吗", "啦"}

    # Learn a shared suffix only with evidence from distinct objects,
    # preserving its spelling and rejecting the same sound in other words.
    examples = [
        ("我们", "womf", Counter({("吧", "ba"): 80})),
        ("你们", "nimf", Counter({("啦", "la"): 70})),
        ("他们", "tamf", Counter({("吧", "ba"): 50})),
    ]
    def forms():
        return object_forms({("们", "mf"): examples}, set("我你他"), {"们": .01})

    assert forms()["我", "wo"] == [("们", "mf", {("吧", "ba"), ("啦", "la")})]
    assert not forms().get(("我", "wa"))
    examples.append(("人们", "rfmf", Counter({("呢", "ne"): 300})))
    assert not forms()
    del examples[2:]
    assert not forms()

    def estimate(extra="", blocked=frozenset()):
        lines = StringIO("辛苦你了\txīn kǔ nǐ le\t50\n辛苦啦\txīn kǔ la\t90\n" + extra)
        return learn(lines, blocked, closers, {"你": .01}, {"你": .0001})

    base = estimate()
    assert base["xbkuni"][0][0] == "辛苦你"
    assert base["xbkunila"][0][0] == "辛苦你啦"
    assert "xbkunima" not in base
    assert "xbkunila" not in estimate("辛苦你拉\txīn kǔ nǐ lā\t120\n")
    assert "xbkunila" not in estimate(blocked={"辛苦你啦"})
    assert not estimate(blocked={"辛苦你了"})
    assert base == estimate("辛苦你了\txīn kǔ nǐ le\t20\n辛苦你啦\txīn kǔ la\t90\n")


def check_collocations():
    from collocations import phrases, support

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


def check_topics():
    from export import add_topics

    words = ["甲" + chr(0x4e10+i) for i in range(56)]
    cn = {f"jx{chr(97+i//26)}{chr(97+i%26)}": [(word, 7.)]
          for i, word in enumerate(words)}
    counts = {word + words[(i+step) % len(words)]: 100 + i*step
              for i, word in enumerate(words) for step in (1, 3, 7)}
    # Rare and out-of-index words, plus helper characters, stay out of the export.
    cn["yibk"] = [("乙丙", 8.)]
    counts["乙丙" + words[0]] = 2000
    counts.update({"丁戊" + word: 500 for word in words})
    counts.update({"甲" + word: 100 for word in words})
    tensors, meta = {}, {}
    add_topics(tensors, meta, cn, counts)
    assert meta["topics"] == "".join(words)
    weights = tensors["topic.weight"]
    assert weights.shape == (len(words), 48) and weights.dtype == np.int8
    assert np.allclose(np.linalg.norm(weights / 127., axis=1), 1, atol=.02)
    add_topics(tensors, meta, cn, counts)
    assert np.array_equal(weights, tensors["topic.weight"])


def check_daily():
    cases = json.loads(Path(__file__).with_name("daily.json").read_text(encoding="utf8"))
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
    punctuation = {"，": ",", "。": ".", "\n": "\n"}
    for group, rows in cases.items():
        for keys, goal in rows:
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


check_endings()
check_deployment_rows()
check_direct_words()
check_spelling_clues()
check_associations()
check_phrase_index()
check_collocations()
check_reply_scores()
check_dialogue()
check_topics()
check_daily()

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
