from pathlib import Path
import json
import sys
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"training"))
from paths import PROCESSED
from flypy import encode,syllable
from adapt_terms import examples
from prepare import document_split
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
