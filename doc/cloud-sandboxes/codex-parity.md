# Codex cloud VM parity

| Status | Workflow | Claude-specific behavior to cover |
|---|---|---|
| [x] | Resume after moving between host, dev container, and VM | Conversation driver brings Claude's JSONL into the target project before ACP resume. Codex needs its dated rollout restored under the same session ID. |
| [x] | Keep history across VM replacement and moves | App snapshots after turns, before a move/deletion, and during credential changes. Provisioning restores the node's mirror. Preserve older Claude copies and keep Codex copies in the same node-scoped backup. |
| [x] | Keep autonomous history on Agent Drive or orchestrator | Supervisor follows Claude projects and restores before wake. Include Codex rollouts in the same backing stores. |
| [x] | Read and copy agent transcripts | Transcript capture reads Claude or Cursor files. Parse Codex rollout text, tools, and usage and make node-mirrored files available to the transcript viewer and its existing copy action. |
| [x] | Resume in a terminal after a move | Codex terminal already launches `codex resume`. Bring the rollout to the target before opening the terminal. |
| [x] | Live migration coverage | Ran Codex on the host, on a disposable Blaxel VM, and back on the host with the same thread ID. Each resumed request contained the earlier prompts and replies. A local Responses API fixture checked the model requests at each hop. |
| [x] | Agent tooling on interactive VM images | Autonomous provisioning already checks the Codex adapter on configured nodes. Agent-enabled images now install both adapters and CLIs. Fork checks accept either adapter, and Codex terminal handoff uses the managed CLI on older images. |
| [x] | Command redirects | The shared Bash PreToolUse script is now registered in Codex’s managed system hooks and Claude’s user settings. |
| [x] | Managed project API credentials | Settings accepts an OpenAI project API key. Replacing or clearing it updates existing VM proxies in place. |
| [x] | Managed ChatGPT subscription credentials | Settings validates and stores a ChatGPT-backed Codex personal access token. VM proxies supply it to OpenAI’s token metadata and ChatGPT hosts. Replacing it for the same ChatGPT user and workspace updates existing proxies in place. |
| [ ] | Verify with a real ChatGPT subscription | Disposable Blaxel VMs passed proxy install, replace, and clear checks with fixture tokens. On the VM, Codex CLI accepted a ChatGPT account fixture and ACP completed a turn with the expected subscription and workspace headers. A positive test against OpenAI requires valid Codex personal access tokens from a ChatGPT workspace that issues them. |

Git transport, node switching, runner-state transfer, relay execution, the transcript store API, and its retention policy are shared. A session transfer carries the provider's history for the existing session ID. Credentials, preferences, and working-tree state follow their own workflows.


Codex rollouts are restored to `$CODEX_HOME/sessions/YYYY/MM/DD` (default `~/.codex`). The portable mirror key is `codex-<rollout timestamp>__<session UUID>.jsonl`. It preserves the thread ID and original rollout filename while allowing the target launch to set a new working directory. The existing Claude mirror keys remain readable.

The transcript window uses the newest retained Codex rollout it can find on the host and in the node’s mirror. For supervised cloud nodes, opening a transcript also checks Agent Drive and the orchestrator without waking the node VM.

An opt-in Blaxel transfer test, `codex_rollout_returns_from_a_real_cloud_vm`,
uses `TOD_TEST_SANDBOX` and `TOD_TEST_SANDBOX_ROOT` with an existing disposable
VM. It exercises the relay upload and download with a synthetic rollout.
The live round trip used the same rollout copy and restore code with three real Codex turns and a local model fixture.

## Managed Codex sign-in

Open **Settings → Cloud sandboxes → Codex ChatGPT subscription** and paste
a Codex personal access token issued by your ChatGPT workspace. TOD verifies
the token with OpenAI before saving it in the credential store. Codex uses
the workspace’s ChatGPT plan. The VM receives a placeholder and the proxy
supplies the token only to `auth.openai.com` and `chatgpt.com`.

Paste a replacement token for the same ChatGPT user and workspace to rotate
it. To switch accounts, clear the existing token before entering the new
one. The stored subscription credential takes precedence over a project API
key. Clearing the subscription token returns future launches to a separately
configured API key or the VM’s own sign-in.

Open **Settings → Cloud sandboxes → Codex API key** to store an OpenAI project
API key. The app sends the key to the VM proxy for requests to
`api.openai.com`. Codex in the VM receives a placeholder. OpenAI bills usage
to the API key’s project. A node-specific Authorization rule for
`api.openai.com` takes precedence.

Paste a replacement key in the same field to rotate it, or use **Clear Codex
key** to remove it. Existing proxy-enabled VMs update in place and keep their
working directories and rollouts. A legacy VM without a proxy is handled on
its next node launch. When neither managed credential is configured, Codex launches with the
VM’s sign-in configuration, including ChatGPT device sign-in.

The Blaxel rotation smoke test sent two deliberately invalid fixture keys to
OpenAI through the same VM proxy. OpenAI reported the expected key suffix
before and after rotation. Clearing the key removed managed sign-in while
the VM kept its test file. The disposable VMs were deleted after verification.

## Copy this computer's Codex sign-in to Blaxel

Enable **Settings → Cloud sandboxes → Use this computer’s Codex sign-in**
to apply this option to newly created Blaxel node VMs. TOD copies the
credential after the VM has been created, including when it was forked from a
Golden Sandbox. TOD checks that the VM’s node label matches the destination
node before reading the credential. Golden Sandbox creation and dev-container
authentication follow their existing paths.

TOD reads `auth.json` from `CODEX_HOME` or `~/.codex` and installs an
access-only copy with mode `0600`. The host retains the refresh token.
Existing manual sign-ins in a VM are preserved. The feature takes precedence
over managed Codex API keys and personal access tokens while enabled. Turning
it off removes TOD’s managed copy from existing node VMs.

TOD resends the current cache before interactive Codex launches, terminal
handoffs, and app-initiated cloud Codex starts or wakes. A VM waking on its
own can use the copied access credential until Codex requires a fresh one.
Use Codex on the host and start or wake the node from TOD to renew the copy.

The original full-file smoke test on December 9, 2026 completed a real
ChatGPT-backed prompt on a disposable Blaxel VM. A second disposable VM
completed the same test with the refresh token removed.

The disposable Golden Sandbox fork test also passed. The Golden Sandbox
stayed credential-free, the child authenticated with the managed access-only
cache and completed a real ChatGPT prompt, and clearing the credential
removed the child’s managed auth files.
