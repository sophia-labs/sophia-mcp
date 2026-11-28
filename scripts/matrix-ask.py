"""Sign in as the local chat owner (owner.json), mention the Agent in the General room, and wait
for its reply in the thread. usage: matrix-ask.py <profile dir> <client url> <text>. Prints one
JSON line; never the password. For scripts/sophia-grapevine-session.sh."""
import json, sys, time, urllib.request, urllib.parse
profile, client, text = sys.argv[1:4]
owner = json.load(open(f"{profile}/services/matrix/owner.json"))
prov = json.load(open(f"{profile}/services/matrix/provisioned.json"))
def http(method, url, body=None, token=None):
    req = urllib.request.Request(url, method=method, data=json.dumps(body).encode() if body is not None else None)
    req.add_header("content-type", "application/json")
    if token: req.add_header("authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(req, timeout=30) as r: return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e: return e.code, json.loads(e.read() or b"null")
code, login = http("POST", f"{client}/_matrix/client/v3/login", {"type": "m.login.password", "identifier": {"type": "m.id.user", "user": owner["user_id"]}, "password": owner["password"]})
assert code == 200, (code, login)
tok = login["access_token"]; room = prov["room_id"]; server = owner["user_id"].split(":", 1)[1]
agent = f"@_grapevine_sophia:{server}"
q = lambda s: urllib.parse.quote(s, safe="")
code, sent = http("PUT", f"{client}/_matrix/client/v3/rooms/{q(room)}/send/m.room.message/t{int(time.time()*1000)}", {"msgtype": "m.text", "body": f"{agent} {text}", "m.mentions": {"user_ids": [agent]}}, tok)
assert code == 200, (code, sent)
ev = sent["event_id"]
for _ in range(180):
    code, th = http("GET", f"{client}/_matrix/client/v1/rooms/{q(room)}/relations/{q(ev)}/m.thread", None, tok)
    hit = next((e for e in (th or {}).get("chunk", []) if e.get("sender") == agent), None) if code == 200 else None
    if hit:
        print(json.dumps({"asked": ev, "room": room, "agent": agent, "reply": hit["content"].get("body")}))
        sys.exit(0)
    time.sleep(1)
print(json.dumps({"asked": ev, "room": room, "agent": agent, "reply": None})); sys.exit(1)
