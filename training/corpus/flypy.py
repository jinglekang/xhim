"""Canonical Xiaohe spelling. Store full syllables separately from layout rules."""
import re
from pypinyin import lazy_pinyin
from pypinyin.constants import PINYIN_DICT
from pypinyin.contrib.tone_convert import to_normal
LEGAL={to_normal(s) for entry in PINYIN_DICT.values() for s in entry.split(",")}
INITIAL = {"zh":"v","ch":"i","sh":"u"}
FINAL = {
    "iu":"q","ei":"w","uan":"r","ue":"t","ve":"t","un":"y","uo":"o",
    "ie":"p","ong":"s","iong":"s","ai":"d","en":"f","eng":"g","ang":"h",
    "an":"j","ing":"k","uai":"k","iang":"l","uang":"l","ou":"z","ia":"x",
    "ua":"x","ao":"c","ui":"v","in":"b","iao":"n","ian":"m"
}
ZERO = {"a":"aa","o":"oo","e":"ee","ai":"ai","ei":"ei","ao":"ao","ou":"ou",
        "an":"an","en":"en","er":"er","ang":"ah","eng":"eg"}
# Syllabic nasals have no initial/final split. Use the zero-initial input
# spellings recorded in Luna Pinyin without changing the source reading.
NASAL_INPUT = {"n": "en", "ng": "eng"}

def syllable(py):
    py=py.lower().replace("ü","v")
    if py not in LEGAL:
        return None
    py=NASAL_INPUT.get(py,py)
    if py in ZERO:
        return ZERO[py]
    head=py[:2] if py[:2] in INITIAL else py[:1]
    tail=py[len(head):]
    if not head or head[0] not in "bpmfdtnlgkhjqxrzcsyw" or not tail:
        return None
    vowel=FINAL.get(tail,tail)
    if len(vowel)!=1 or vowel not in "abcdefghijklmnopqrstuvwxyz" or (tail==vowel and tail not in "aoeiuv"):
        return None
    return INITIAL.get(head,head)+vowel

def encode(text):
    keys=[]
    for part in re.findall("[一-鿿]+|[A-Za-z0-9]+|.",text):
        if part.isascii() and part.isalnum():
            keys.append(part.lower())
        elif part[0]>="一" and part[0]<="鿿":
            for py in lazy_pinyin(part):
                k=syllable(py)
                if not k:
                    return None
                keys.append(k)
        else:
            return None
    return "".join(keys)
