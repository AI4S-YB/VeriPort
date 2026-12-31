# Running VeriPort with pi

[简体中文](pi.zh-CN.md)

[pi](https://pi.dev) is an open-source coding agent (MIT, [earendil-works/pi](https://github.com/earendil-works/pi)). `veriport launch` drives it by default; Claude Code remains available with `--agent claude`.

Both agents run the same workflow: the same entry skill (`skills/port`), the same eight role prompts (`agents/`), the same guard rules, the same independent evaluator and the same report. What differs is the plumbing that connects the agent to them.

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

   On Windows, in PowerShell:

   ```powershell
   irm https://pi.dev/install.ps1 | iex
   ```

   With Node.js already installed, `npm install -g --ignore-scripts @earendil-works/pi-coding-agent` works on all of them.

   On Windows VeriPort looks for the standalone `pi.exe` first, then for the `pi.cmd` that npm or the installer creates. It does not run `pi.cmd` through cmd.exe: it reads the entry script out of it and starts that with Node.js, so line breaks, quotes and percent signs in the task arrive unchanged. A launcher written by another tool that does not name its entry script shows up as not installed. If pi still shows as not installed after you install it, reopen VeriPort so that it gets the new PATH.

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

### Thinking and context size

In a run through the gateway, whether each model can think, which thinking levels it accepts, and its context and output limits all come from the gateway's model list (`reasoning`, `reasoning_levels`, `context_window` and `max_output_tokens` in `/v1/models`).

- Unless you choose otherwise, the thinking level is `medium`. A model without that level gets the next higher one it supports: one that offers low, high and max runs at `high`.
- Unless you choose otherwise, one response is limited to 64,000 tokens. It never exceeds half the context.
- What the gateway does not say falls back to cautious values: no thinking, a context of 200,000, an output of 16,384.
- The Tasks page (Run in the web version) and `veriport launch` show the values each model will run with.

To change them, choose a model on the Models page and set its thinking, context and output limit there. The setting belongs to the model: every role that uses it runs that way, from the next run on, in every working directory. On the command line:

```bash
veriport launch --request "..." --model kimi/k3 --thinking low --context 200k --max-output 32k
```

A plain value applies to every model of the run; `--thinking deepseek/deepseek-flash=off` applies to one, and the option can be repeated. The command line does not use the settings from the Models page. A value the model does not support is refused before the run starts.

The level actually used is recorded in the session files in `pi-sessions/` (`thinking_level_change`).

With pi's own login, pi decides all of this; with Claude Code, Claude Code does.

## Independent audits

After the implementer, validator or perf agent returns in a real run, Pi starts an auditor with a fresh context and the current worktree's `veriport supervise --json` results. It can read and search public files only. The supervisor sees both handoffs. The auditor runs again after a fix. Trial runs skip the automatic call. The Claude Code workflow asks the supervisor to dispatch this role explicitly.

Choose a model with `--role-model auditor=<model>` or in Models. Each audit uses extra model tokens and time. These calls leave the reviewer's two rounds available. A model recommendation guides the supervisor. Only the deterministic rules block an operation directly, and neither kind of audit changes signed results or records a ruling.

The Timeline shows the latest audit and a filter for prior reports. A pause applies to the affected step. A repair calls for a new run on the changed code. A research question belongs on Decisions. An interrupted audit needs a retry. A clear report covers only what was inspected.

## An agent that goes round in circles

Some models run the same few commands again and again. The extension looks at each agent's latest tool calls: when the last 8 consist of only one or two different calls, or the last 12 of three, those calls are no longer run and the agent is told to take a different step. Once it has done something else, it may run them again.

An agent that keeps sending the refused calls, or falls into one loop after another without changing a file, is stopped. When a role is stopped, the supervisor is told and can call it again with a fresh context; when the supervisor itself is stopped, the run ends.

Changing a little each time without getting anywhere is not something this check can see. Other counts take care of that: one call of a role has a time limit (45 minutes by default, `--role-minutes`), and a milestone whose implementer makes no progress several times in a row is approached differently and in the end marked blocked, with a question for you on the Decisions page.

## Progress reports

During a run, a separate model call reads the run's log about every 10 minutes and says in one to three sentences how far the project is, and once more when the run ends. It does not go through pi: the agent that does the work only hands out tasks and spends no turns on reporting. The reports appear on the Agent activity page (the Terminal page on the web) and in `veriport runs`.

- It uses the supervisor's model by default. Choose a cheaper one under "progress report" on the Models page or with `--summary-model <model>`; "No progress reports" or `--summary-model off` turns it off.
- Each report costs one model call; nothing is called when there is no new activity.
- It needs the model gateway. With the agent's own sign-in there is no interface to call directly.
- The reports are for people only. They are not part of the acceptance report and do not affect the verdict; `veriport report` decides that.

## When a round falls short: review it, then start the next

When a run ends without meeting its contract (time limit, stopped, an error, or it stopped by itself halfway), VeriPort writes a review of the round: what happened, where the time went, what was learned, and how to go on: keep going, do a smaller part first, or decide a few things yourself first. It includes a request you can use as it is. The review appears under the task on the Tasks page (the Run page on the web); on the command line, use `veriport runs review <id>`.

"Use this request for the next round" fills in the start page. Change the request if you like; nothing starts until you press Start. On the command line it is `veriport launch --after <id>`; without `--request` it uses the request from the review. The new supervisor first reads a handoff, `<id>.handoff.md`: how far the last round got, the open differences, what is waiting for you, the lessons from the review, and an outline of the rounds before that.

- **Same scope**, or the contract is not approved yet: the work continues in the same project.
- **Different scope** and the old contract is approved: a new project is created beside the old one. It takes over the profile, the reference software, the probe inputs and the code that is still useful; the old project stays as it is. Only what is ported gets smaller, not the acceptance criteria. The code has to pass the new project's checks again, and decisions you made in the old project have to be made again.
- This is not the same as Resume. Resume goes on in the original conversation and suits a run that was interrupted. The next round is a new conversation that has only the handoff, and suits a change of approach.

A review costs one call to the supervisor's model. It is not written automatically for runs under 10 minutes, runs that met the contract or stopped at the first gate, or when progress reports are off; in those cases press Review yourself. It is written by a model from the log, is not part of the acceptance report and does not affect the verdict. With the agent's own sign-in there is no review, but you can still start a next round; its handoff has only the facts computed by the program.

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
| `<id>.retro.json` | the review of this round |
| `<id>.handoff.md` | the handoff this round received from the one before |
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
- Thinking: in a trial run with kimi-k3.1-pro, the supervisor and the roles ran at level `high`, and their sessions contain thinking.
- Loop check: with a fake model that keeps alternating two commands, the 8th call was refused, the role was stopped at the 14th, and the supervisor was told.

Messages and live text rely on pi's RPC mode (`pi --mode rpc`), driven by `veriport drive`; this is used on macOS and Linux only. On Windows pi still runs with `--mode json` and has neither.

The oldest pi that VeriPort accepts is 0.99.2: it knows every command-line option VeriPort starts it with (checked against its source; no run has been made with that version). With an older one, a run is refused with a note on how to update.

On Windows, finding and starting a pi installed by npm or the installer is covered by automated tests only; it has not been installed or run on a real Windows computer. The same goes for installing pi with npm from the Setup page there.

Not tested: pi's own login (`--own-login`), Linux and Windows, loading the extension by hand in interactive pi, installing pi from the Setup page, starting a pi run from the web page, the Resume button on a real interrupted pi run, typing into the desktop app's message box (it takes the same path as `veriport runs say`), whether a message sent while the supervisor waits for a role agent arrives once that agent reports back, and a port that runs all the way to a signed evaluation of every milestone.
