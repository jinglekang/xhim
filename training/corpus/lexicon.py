"""Build a deterministic phrase index and encode evaluation data. Run from project root."""
from collections import Counter,defaultdict
import importlib.util
import json
import math
from pathlib import Path
import random
import re
from pypinyin import pinyin, Style
from pypinyin.constants import PHRASES_DICT
from pypinyin.contrib.tone_convert import to_normal

from training.corpus.flypy import NASAL_INPUT, encode, syllable
from training.corpus.prepare import document_split, mdn_documents
from training.corpus.technical import technical
from training.paths import PROCESSED as DATA

def save(name,obj):
    tmp=Path(name).with_suffix(".tmp")
    tmp.write_text(json.dumps(obj,ensure_ascii=False,separators=(",",":")),encoding="utf8")
    tmp.replace(name)


def english_lexicon(counts):
    preferred={x.lower():x for x in counts["tech"]}
    # Canonical product names, file formats and abbreviations at decode time.
    # Keep these separate from the random training sentence generator.
    for word in ("OneDrive Teams Outlook Office Slack Notion Ubuntu WSL "
                 "CSV DOCX XLSX PPTX FAQ CRM PR").split():
        preferred[word.lower()]=word
    en={}
    spellings={}
    for key,n,forms in counts["en"]:
        word,hits=forms[0]
        if n>=6 or (hits>=2 and word.isalpha() and len(word)>=5):
            en[key]=[preferred.get(key,word),n]
            spellings[key]=forms
    for k,w in preferred.items():
        en[k]=[w,max(en.get(k,["",0])[1],1600)]

    # Code and markup are excluded from LM training. Recover whole identifiers
    # from the training documents only, without feeding code into the LM.
    identifiers=defaultdict(Counter)
    token=re.compile(r"(?<![A-Za-z0-9_])[A-Za-z]{5,24}(?![A-Za-z0-9_])")
    for key,text in mdn_documents():
        if document_split("mdn",key)!="mdn":
            continue
        for word in token.findall(text):
            identifiers[word.lower()][word]+=1
    for key,forms in identifiers.items():
        word,n=forms.most_common(1)[0]
        if key not in en and n>=2:
            # Code-only names can match a complete token but should not
            # dominate the completion lists for short prefixes.
            en[key]=[word,min(n,99)]
            spellings[key]=forms.most_common(3)

    variants={}
    for key,forms in spellings.items():
        # Suppress rare spellings of common terms (e.g. HTMl) so they
        # don't crowd out distinct Chinese candidates on the first page.
        default,freq=en[key]
        choices=[[word,n] for word,n in forms if word!=default and n>=max(2,0.01*freq)]
        if choices:
            variants[key]=choices
    # Use natural contexts only. Repeated synthetic templates would drown
    # out genuine uses such as a different casing for a property and a header.
    nearby=defaultdict(Counter)
    token=re.compile(r"[a-zA-Z][a-zA-Z0-9]*")
    for name in ("talk","mdn","wiki"):
        with (DATA/(name+".txt")).open(encoding="utf8") as f:
            for line in f:
                for m in token.finditer(line):
                    word=m[0]
                    key=word.lower()
                    if key not in variants:
                        continue
                    left=line[:m.start()].rstrip()[-2:]
                    right=line[m.end():].lstrip()[:2]
                    for cue in (left+"_", "_"+right):
                        if re.fullmatch(r"(?:[一-鿿]{2}_|_[一-鿿]{2})",cue):
                            nearby[key,cue][word]+=1
    hints=defaultdict(dict)
    for (key,cue),forms in nearby.items():
        word,n=forms.most_common(1)[0]
        # Two observations can only pass when they agree. A single
        # occurrence or a single neighboring character is too ambiguous.
        if n>=2 and n>=0.75*forms.total() and any(w==word for w,_ in variants[key]):
            hints[key][cue]=word
    return {"en":en,"pinned":list(preferred),"variants":variants,"caseHints":hints}

def encode_sets():
    dev=defaultdict(list)
    rng=random.Random(511)
    for text in (DATA/"dev.txt").read_text(encoding="utf8").splitlines():
        if re.search("[0-9]|[a-zA-Z] [a-zA-Z]",text): continue
        t=text.replace(" ","")
        group="mix" if re.search("[a-zA-Z]",t) else "chinese"
        if 3<=len(t)<=(18 if group=="mix" else 10):
            dev[group].append([t,"dev",""])
    for arr in dev.values():
        rng.shuffle(arr)
        del arr[400:]
    for name,groups in [("dev",dev),("test",json.loads((DATA/"test.json").read_text(encoding="utf8")))]:
        save(DATA/(name+"_keys.json"), {k:[[encode(text),text] for text,_,_ in v] for k,v in groups.items()})

def main():
    counts=json.loads((DATA/"counts.json").read_text(encoding="utf8"))
    lex=defaultdict(dict)
    freq=Counter()
    def put(k,w,f):
        if k:
            lex[k][w]=max(f,lex[k].get(w,0))
    modern=Counter()
    for phrase, readings in PHRASES_DICT.items():
        for ch, syllables in zip(phrase,readings):
            modern[ch+to_normal(syllables[0])]+=1
    hz=dict(counts["zh"])
    for b in range(0xb0,0xf8):
        for a in range(0xa1,0xff):
            ch=bytes([b,a]).decode("gb2312",errors="ignore")
            if ch: hz.setdefault(ch,1)
    nasals={}
    for ch,n in hz.items():
        readings=pinyin(ch,style=Style.NORMAL,heteronym=True)[0]
        # Only standalone nasals get both input spellings. An incidental
        # nasal reading must not give an unrelated character a high prior.
        if all(py in NASAL_INPUT for py in readings):
            nasals[ch]=readings
        for i,py in enumerate(readings):
            common = i==0 or ch+py in COMMON or ch in nasals
            if common or modern[ch+py]:
                put(syllable(py),ch,n*(1 if common else min(.25,.01*modern[ch+py])))
    dictionary=Path(importlib.util.find_spec("jieba").origin).with_name("dict.txt")
    for line in dictionary.read_text(encoding="utf8").splitlines():
        word,n,_=line.split()
        if word in nasals:
            for py in nasals[word]:
                put(syllable(py),word,int(n))
        if int(n)>=4 and re.fullmatch("[一-鿿]{2,7}",word):
            freq[word]+=int(n)
    # Repeated short segments from the chat and technical training splits.
    for domain,weight in [("talk",24),("mdn",12),("extra",10)]:
        words=Counter((DATA/(domain+".txt")).read_text(encoding="utf8").splitlines())
        for word,n in words.items():
            if n>=2 and re.fullmatch("[一-鿿]{2,6}",word):
                freq[word]+=weight*n
    for w in "双拼 混输 混打 输入法 拼音 小鹤 候选词 开源 代码 编程 生成式 大模型 你好 谢谢 再见 麻烦 早上好 提交 训练 模型 神经网络 键盘 上屏 重排 语料 数据库 部署 服务端 前端 后端 深度学习 下载 安装 文档 服务器 文件 浏览器 接口 变量 人工智能 测试 凑的".split():
        freq[w]+=1800
    for word,n in freq.items():
        put(encode(word),word,n)
    out={k:[[w,round(math.log(65e6/max(n,0.01)),3)] for w,n in sorted(d.items(),key=lambda t:-t[1])]
         for k,d in lex.items()}
    obj={"cn":out,**english_lexicon(counts)}
    obj["technical"]=technical(obj["en"])
    save(DATA/"lexicon.json",obj)
    print("word readings",sum(map(len,lex.values())),"english",len(obj["en"]),
          "with spelling alternatives",len(obj["variants"]))
    encode_sets()
    print("evaluation keys ready")
COMMON=set("的de 得de 得dei 地de 着zhe 了le 还hai 还huan 行xing 行hang 和he 长zhang 长chang 谁shei 要yao 都dou 都du 为wei 好hao 说shuo 在zai 重zhong 重chong 乐le 乐yue 数shu 这zhe 便bian 没mei 觉jue 会hui 过guo 只zhi 大da 调tiao 调diao 给gei 更geng".split())
if __name__=="__main__": main()
