import json, glob, collections

for p in glob.glob(r"crates\ferrous-obsimport-ffi\tests\fixtures\**\*.json", recursive=True):
    try:
        d = json.load(open(p, encoding="utf-8"))
    except Exception as e:
        print("skip", p, e)
        continue
    if not isinstance(d, dict):
        continue
    names = [s.get("name") for s in d.get("sources", []) + d.get("groups", []) if isinstance(s, dict)]
    dup = [(n, c) for n, c in collections.Counter(names).items() if c > 1]
    if dup:
        print(p, dup)
print("done")
