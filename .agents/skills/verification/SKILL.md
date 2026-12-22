---
name: verification
description: Verification after implementing a new feature
disable-model-invocation: true
user_invocable: true
---

Launch a subagent that runs the app on a data root of its own and drives it over
its inspection socket, fixing and verifying until the behavior is confirmed
correct. Give it these commands:

```bash
R="$AGENT_SCRATCH_DIR/tod-root"
cargo build -p tod -p tod-cli
./target/debug/tod --seed-smoke-root "$R"          # a new root with sample tasks
TOD_AGENTD_AGENT=mock ZGX_INSPECT_SOCKET=1 ZGX_OFFSCREEN=1 ./target/debug/tod --data-root "$R" &
python3 -I .agents/skills/shepherd-common/scripts/inspect_tod.py "$R" mode      # answers once the window is up
```

"Driving the app" in [shepherd-ui](../shepherd-ui/SKILL.md) says how to read and
act on the window. Runs use a fake agent (`TOD_AGENTD_AGENT=mock`); the chat has
none, so do not send a message there.

When done, stop both programs by this root and nothing else:

```bash
kill $(python3 -I .agents/skills/shepherd-common/scripts/inspect_tod.py "$R" pid)
pkill -f "tod-agentd.*$R"
```
