"""Drives the real useSystemAudio hook in headless Chrome with a faked Tauri backend and scripted events."""
import json, subprocess, urllib.parse, sys, re
C="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
def run(script, stt="live", budget=40000):
    url="http://localhost:1420/tests/frontend-flow/mock-listen.html?stt=%s&s=%s"%(stt, urllib.parse.quote(json.dumps(script)))
    out=subprocess.run([C,"--headless=new","--disable-gpu","--window-size=760,800","--virtual-time-budget=%d"%budget,"--dump-dom",url],capture_output=True,text=True,timeout=120).stdout
    m=re.search(r'<title>(.*?)</title>',out,re.S)
    if not m: return None
    import html; return json.loads(html.unescape(m.group(1)))
# The first load after the dev server starts is slow (it bundles dependencies); do one throwaway load so
# no scenario races it.
run([], budget=60000)
fails=0
def check(name, cond, detail=""):
    global fails
    print(("  PASS " if cond else "  FAIL ")+name+(("  "+detail) if detail else ""))
    if not cond: fails+=1

print("S1 two utterances answered one after the other; listeners registered once")
r=run([[1500,"toggle"],[3000,"final",1,1,"what is a closure"],[6500,"final",1,2,"and a generator"]])
check("two requests, in order", r and r["calls"]==["what is a closure","and a generator"], str(r and r["calls"]))
check("nothing cancelled", r and r["cancels"]==0, str(r and r["cancels"]))
check("each speech listener registered exactly once (never re-subscribed)", r and all(v==1 for k,v in r["listeners"].items() if k in("speech-final","speech-detected","speech-endpoint")), str(r and r["listeners"]))

print("S2 a newer utterance cancels the running answer and carries its words forward")
r=run([[1500,"toggle"],[3000,"final",1,1,"tell me about your project"],[3500,"final",1,2,"how big was the team"]])
check("two requests", r and len(r["calls"])==2, str(r and r["calls"]))
check("the first answer was cancelled", r and r["cancels"]==1, str(r and r["cancels"]))
check("request 2 includes the unanswered first question as earlier context", r and len(r["calls"])==2 and r["calls"][1].startswith('(Earlier, the other side also said: "tell me about your project")') and r["calls"][1].endswith("how big was the team"), str(r and r["calls"][1:] ))
check("the screen shows only the second answer (no mixed text)", r and "ans:(Earlier" in r["text"] and "ans:tell me about" not in r["text"], "")

print("S3 events from a capture that was never started are ignored")
r=run([[1500,"toggle"],[3000,"final",99,1,"ghost from another capture"],[3500,"final",1,1,"real one"]])
check("only the real utterance was answered", r and r["calls"]==["real one"], str(r and r["calls"]))

print("S4 an older utterance that finishes late does not start an answer, but is not lost")
r=run([[1500,"toggle"],[3000,"final",1,2,"second said, finished first"],[3300,"final",1,1,"first said, finished late"],[6500,"final",1,3,"third"]])
check("exactly two requests (the late one started none)", r and len(r["calls"])==2, str(r and r["calls"]))
check("the late line rides along with the next request", r and len(r["calls"])==2 and '"first said, finished late"' in r["calls"][1] and r["calls"][1].endswith("third"), str(r and r["calls"][1:]))
check("the running answer was not cancelled by the late one", r and r["cancels"]==0, str(r and r["cancels"]))

print("S5 after stopping capture, late results are ignored")
r=run([[1500,"toggle"],[3000,"toggle"],[3500,"final",1,1,"too late"]])
check("no request was made", r and r["calls"]==[], str(r and r["calls"]))

print("S6 a new capture invalidates the old one and stops its answer")
r=run([[1500,"toggle"],[3000,"final",1,1,"first capture question"],[3400,"toggle"],[3900,"toggle"],[4400,"final",1,2,"late event from capture 1"]])
check("the running answer was cancelled when capture stopped", r and r["cancels"]>=1, str(r and r["cancels"]))
check("the late event from the old capture started nothing", r and r["calls"]==["first capture question"], str(r and r["calls"]))

print("S7 one-shot speech engine: a slow first transcription cannot be overtaken (order kept)")
r=run([[1500,"toggle"],[3000,"detected",1,1,"SAY:question one|DELAY:900"],[3200,"detected",1,2,"SAY:question two|DELAY:0"]],stt="oneshot",budget=50000)
check("answers started in utterance order", r and len(r["calls"])>=1 and "question one" in r["calls"][0], str(r and r["calls"]))
check("the second question superseded the first and carried it", r and len(r["calls"])==2 and r["calls"][1].startswith('(Earlier, the other side also said: "question one")') and r["calls"][1].endswith("question two"), str(r and r["calls"]))
check("exactly one answer was cancelled", r and r["cancels"]==1, str(r and r["cancels"]))

print("\n%s"%("ALL PASSED" if fails==0 else "%d FAILED"%fails))
sys.exit(1 if fails else 0)
