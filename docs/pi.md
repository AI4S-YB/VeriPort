# Running VeriPort with pi

[简体中文](pi.zh-CN.md)

[pi](https://pi.dev) is an open-source coding agent (MIT, [earendil-works/pi](https://github.com/earendil-works/pi)). `veriport launch` drives it by default; Claude Code remains available with `--agent claude`.

Both agents run the same workflow: the same entry skill (`skills/port`), the same six role prompts (`agents/`), the same guard rules, the same independent evaluator and the same report. What differs is the plumbing that connects the agent to them.

| | pi (default) | Claude Code (`--agent claude`) |
|---|---|---|
| Guard on every tool call | `pi/veriport.ts`, a pi extension that asks `veriport guard` | The plugin's hook (`hooks/hooks.json`) |
| Role agents | The `veriport_role` tool starts each role in its own pi process | Claude Code subagents |
| Model | A gateway, or pi's own login | A gateway, or your Claude Code login |
| A command that never returns | Stopped after 10 minutes unless it sets its own `timeout`; pi itself has no limit, so the extension adds one | Claude Code's own limit |
| `veriport launch`, `veriport runs` | Yes | Yes |
| Desktop app and web page | Yes. Choose the agent on the New task page. pi runs without a terminal of its own: the Agent activity page (Terminal page on the web) shows what the supervisor and each role do, read from the run's log, and what they are writing right now, word by word |
| Saying something to a running run | Type in the box at the bottom of the Agent activity page (Terminal page on the web), or run `veriport runs say <id> "<text>"`. The supervisor reads it after its current step; while it waits for a role agent, that is when the agent reports back | Type in Claude Code's own terminal | Yes, with Claude Code's own terminal, which you can type into |
| Resuming an interrupted task | In the desktop app: the same pi session is continued (`pi --session`) | In the desktop app |

## Set it up

1. Install pi (it needs Node.js 22.19 or later; the installer can install that too):

   ```bash
   curl -fsSL https://pi.dev/install.sh | sh
   ```

   or `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`.

2. Check:

   ```bash
   veriport doctor
   ```

   It lists `pi` and `Claude Code` and says which one a run would use. With pi missing, runs need `--agent claude`.

Nothing is installed into pi. The launcher loads VeriPort's extension and entry skill for that one process and switches off everything else you have installed in pi (extensions, skills, prompt templates, MCP servers, project-local settings), so that no tool call goes around the guard.

## Choose how to reach a model

**A model gateway** (the default, `http://127.0.0.1:3425`; `--gateway <address>` for another one; `VERIPORT_GATEWAY_KEY` for its key). The gateway must speak the Anthropic Messages API. It is registered as a model source for the one pi process being launched, which uses its own pi configuration directory inside the working directory (`.veriport-runs/pi-config/`). Your usual pi login, settings and sessions are neither read nor changed.

```bash
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust" --model <model>
```

**pi's own login** (`--own-login`). Log in once with `pi auth`, see what you can use with `pi --list-models`, and write the model as `provider/model`:

```bash
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust" --own-login --model <provider>/<model>
```

`--role-model implementer=<model>` gives one role its own model, with either agent.

## Progress reports

During a run, a separate model call reads the run's log about every 10 minutes and says in one to three sentences how far the project is, and once more when the run ends. It does not go through pi: the agent that does the work only hands out tasks and spends no turns on reporting. The reports appear on the Agent activity page (the Terminal page on the web) and in `veriport runs`.

- It uses the supervisor's model by default. Choose a cheaper one under "progress report" on the Models page or with `--summary-model <model>`; "No progress reports" or `--summary-model off` turns it off.
- Each report costs one model call; nothing is called when there is no new activity.
- It needs the model gateway. With the agent's own sign-in there is no interface to call directly.
- The reports are for people only. They are not part of the acceptance report and do not affect the verdict; `veriport report` decides that.

## Trial run and real run

pi has no mode that asks before acting, so the two permission modes mean this:

- **Trial run** (the default, `--permission-mode acceptEdits`): files can be read and written, and the only commands that run are plain `veriport` commands (no pipes, redirection or other programs). The workflow stops early. It confirms that pi, the model and the extension work together.
- **Real run** (`--permission-mode bypassPermissions`): commands run without confirmation. A port has to build and run the reference software, so only this mode can finish. Use it only in a directory and on a machine you are willing to hand over; the guard protects the files of a VeriPort project and the `veriport` command, not the rest of the machine.

```bash
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust; the source is in ~/src/fastx_toolkit" \
  --model <model> --permission-mode bypassPermissions --max-hours 3
veriport -C ~/ports runs          # what the supervisor and each role are doing
```

The three things only you can do during a run are the same as with Claude Code: the first gate (`veriport decide W`), the holdout data, and the decisions once the port agrees. See [Getting started](getting-started.md#6-three-things-only-you-can-do-during-a-run).

## What a run leaves behind

In `<working directory>/.veriport-runs/`:

| File | What it is |
|---|---|
| `<id>.jsonl` | pi's JSON event stream, without the token-by-token updates |
| `<id>.brief.json` | the progress reports |
| `<id>.err`, `<id>.exit` | Error output and the exit code |
| `pi-sessions/` | pi's own session files: the supervisor's and one per role agent call |
| `pi-config/` | The pi configuration directory of gateway runs |

The project's event log (`veriport log`, the Timeline page of the app) records delegations, returns and refused calls the same way for both agents.

## How far this has been verified

Tested on macOS with pi 1.4.0, through a gateway:

- The guard refuses a write to `veriport/lock.json` and a read of `holdout/` by the implementer, and records both in the event log.
- A role agent runs in its own process with its role, and the delegation and return are recorded.
- Real runs from one sentence went through project creation, profiling, the first gate, the contract and the validator, and reached the implementer.
- A run started from the desktop app shows the supervisor and the roles on the Agent activity page; the web page shows the same run on its Run and Terminal pages.
- pi continues a session given with `--session`, which is what resuming a task relies on.
- Live text: what the supervisor and a role are writing shows up word by word in the desktop app and on the web page.
- Messages to a running run: text sent from the web page's box and with `veriport runs say` reached the supervisor after the passage it was writing, and it acted on it.

Messages and live text rely on pi's RPC mode (`pi --mode rpc`), driven by `veriport drive`; this is used on macOS and Linux only. On Windows pi still runs with `--mode json` and has neither.

Not tested: pi's own login (`--own-login`), Linux and Windows, loading the extension by hand in interactive pi, installing pi from the Setup page, starting a pi run from the web page, the Resume button on a real interrupted pi run, typing into the desktop app's message box (it takes the same path as `veriport runs say`), whether a message sent while the supervisor waits for a role agent arrives once that agent reports back, and a port that runs all the way to a signed evaluation of every milestone.
