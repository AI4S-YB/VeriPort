# Getting started: from install to a first real run

English · [简体中文](getting-started.zh-CN.md)

This guide covers local installation, Claude Code, starting a port and researcher decisions. The original walkthrough used macOS on Apple silicon. See [Execution environments](execution-guide.md) for Windows authoring, Linux workers, independent evaluation and server scheduling.

There are five steps. The first four are done once:

| Step | What | Roughly |
|---|---|---|
| 1 | Install VeriPort | 10 minutes, mostly compiling |
| 2 | Set up Claude Code and a model | 5 minutes |
| 3 | Set up the independent evaluator | 5 minutes |
| 4 | Replay the bundled example, without a model | 1 minute |
| 5 | Launch a real port | tens of minutes to hours |

## Windows desktop (experimental)

1. On x64 Windows 10 version 1809 or newer, extract the entire Windows ZIP. Open `bin\veriport-ui.exe`. Keep `veriport.exe` beside it and the plugin files in the parent directory. If your existing archive only has the CLI, download the updated desktop build.
2. Use [Git for Windows](https://gitforwindows.org/) for Git and the plugin's Git Bash hooks. Choose a local agent if needed. A local Rust toolchain, Visual Studio C++ Build Tools and the Windows SDK are needed only for native Rust builds.
3. Choose a login or gateway on Models. On Tasks, choose a working directory, enter a task and select **Ask me each time** for your first run. Start opens **Agent activity**. Accept the directory prompt only if you trust the folder.
4. Click an avatar to see the agent’s messages, tool calls and results. Click it again or select **All** to restore the merged log. Open **Live terminal** to type. Paste with Ctrl+V and copy a selection with Ctrl+Shift+C. Ctrl+C interrupts when there is no selection. Closing the window leaves the session running. Reopen the same directory and click **Watch** to reconnect. **Stop** ends the run and its descendants.

Native sessions and Linux builds over SSH work without WSL. For a Linux build host select **Build on Linux** in Setup and review its files. For server scheduling use an empty client directory and select **Server scheduler**. Windows has no built-in evaluation sandbox. Follow the [service setup](execution-guide.md) and verify isolation before running untrusted code.

## Without the command line: set it up in the app (macOS)

Download the macOS archive, unpack it and double-click `VeriPort.app`. The first time, it opens on the Setup tab:

1. **Set up everything** installs what is missing. For Claude Code and Rust it first measures how fast each download source (mirrors in China and the official ones) is from where you are, and starts with the fastest; a source that stalls or fails is replaced by the next one, continuing from what has been downloaded. You can also choose the source for Claude Code yourself. The evaluator is set up as a folder on this computer. If the build tools are missing, macOS shows its own install window for you to confirm.
2. **Models** page: enter the base URL and API key your provider gave you, press *Save and connect* and choose a model from the list; if the provider does not list its models, type the name. *Test this model* confirms that it answers. Each of the seven agents can have its own model; those you leave alone use the supervisor's. All of them come from the one base URL, so mixing providers needs an address that serves several. You can also sign in with a Claude account instead.

   ![Models](models.png)

3. *Next* leads to the Tasks tab: write one sentence, choose the working directory, choose whether Claude Code asks before each command or works on its own, choose whether the contract (what is ported, and how good it has to be) waits for your approval, and start.
4. The app opens **Agent activity**. Click an avatar to filter the log or **All** to see everyone. Open **Live terminal** to type directly to Claude Code. The run continues when you close the window, until you stop it or reach the time limit.

   ![Terminal](terminal.png)

5. **Decisions** shows items that need your attention. Click **Code and output** to inspect cited lines and saved output in the right sidebar. Use **Read the file** for the full record or **Ask why** to ask a read-only agent to check the evidence. **Have the agents find out** passes on what only running something can settle. Choose an option, enter your name and click **Record** to make it official. If you chose to approve the contract yourself, it appears here too. Before approving, click **Read and edit** to read the contract and the specs on the **Documents** page and change them as you like. Open **Live terminal** and tell Claude Code to continue. If the run ended, click **Continue the port** to prepare the next run.

   ![Decisions](decide.png)

## Respond to requests in the desktop app

**Agent activity** combines the main session with the subagent logs Claude Code retains. Filter live and finished runs by role. Multiple assignments to one role appear together. Missing transcripts or role metadata can leave gaps.

On **Tasks**, use **Watch** to reconnect to a live run. **Resume** starts another run of an ended interactive task with the original Claude conversation, working directory, model and launch permissions. The time limit restarts. Keep the transcript and connect with the original login or gateway. Runs sharing a conversation appear under one task.

In **Role activity**, expand a row to inspect the call and result. **Live terminal** shows Claude Code directly. Both views share the same controls. A mode change also applies to a pending request.

- **Manual** is the default. Allow once, deny, or allow the detected tool for this run.
- **By rule** starts with Bash and internal SendMessage requests selected. Click a tool to toggle it, including PowerShell. Adding a rule from a prompt in manual mode selects only that tool.
- **Allow all** selects the one-time Yes option for every recognized tool prompt, including tools outside the rules. This lets tools run commands, access files and use the network without review. Use only for trusted tasks. It leaves Claude Code’s permanent permissions unchanged.

Auto-approval stays active across pages and role filters for the selected run. Switching tasks, typing in the terminal, closing the window or resuming an ended task resets it to manual. Directory trust still needs a manual choice and contract approval follows the run settings. Check **Agent activity** for requests marked **Review**. Use **Live terminal** when the choices cannot be identified. A denial without a prompt cannot be overridden here.

Good to know:

- Claude Code goes into `~/.config/veriport/tools`: no administrator rights, no change to your shell. If you already have Claude Code, yours is used. Rust goes to its standard places, `~/.cargo` and `~/.rustup`.
- A file downloaded from npm or its mirror is installed only after npm's own signature on it has been verified.
- The API key is kept in `~/.config/veriport/connection.json`, readable only by you, and is sent only to the address it was saved with. The agent in a run needs that key to reach the model, so it can read it.
- The app is not signed with an Apple developer certificate yet. If macOS blocks it, choose *Open Anyway* in System Settings › Privacy & Security.

Steps 1 to 3 below are the command-line way; if you have set things up in the app, go straight to step 5. The decisions only you can make during a run (6.1 and 6.3) have buttons on the Decisions page; preparing the holdout data (6.2) still needs the command line.

## Linux and Windows (WSL): set it up in the browser

On Linux the browser interface includes an interactive Terminal page. Agent filters and approval cards are desktop features. On Windows use the hosted SSH connection, or install the Linux version inside WSL for local use.

1. Download the Linux archive from the [Releases page](https://github.com/AI4S-YB/VeriPort/releases) (`x86_64` for most computers), then unpack and start it in a Linux or WSL terminal:

   ```bash
   mkdir -p ~/opt && tar -xzf veriport-<version>-x86_64-unknown-linux-musl.tar.gz -C ~/opt
   ~/opt/veriport-<version>-x86_64-unknown-linux-musl/start-web.sh
   ```

2. Your browser opens by itself. If it does not, copy the link from the terminal. A link works once; press Enter in that terminal for a new one, for example to use another browser.
3. Follow the page from there: *Set up everything* on Setup, the base URL and API key on Models, then start on Run.

Good to know:

- **Keep that terminal window open while you use the page.** Closing it stops the page; a run that has started goes on, and `start-web.sh` shows it again. WSL is the exception: once every WSL window is closed, Windows may shut WSL down, and the run with it.
- The build tools and git need the administrator password. If they are missing, the Setup page gives you the one command for your system to copy into a terminal.
- In WSL, keep the working directory under `~`, not under `/mnt/c`, which is much slower.
- The page is served to this computer only, and only to whoever has the link. On a remote server, forward the port with `ssh -L` as the terminal tells you, and open the link on your own computer.
- With `bin` on your `PATH`, run `veriport web`; `veriport -C <directory> web` chooses the working directory, `--port` the port, and `--no-open` only prints the link.

## Let an agent do the setup

Steps 1 to 4 can be handed to a terminal agent that can run commands. The repository has a prompt written for one: [setup-prompt.md](setup-prompt.md). It first asks you five questions (where the source goes, how to reach a model, the evaluator directory, whether to install the desktop app, whether it may edit your shell startup file), then checks, installs and verifies step by step, and ends with a table of results.

In [WispTerm](https://github.com/xuzhougeng/wispterm): open the Copilot sidebar (Cmd+Shift+A on macOS, Ctrl+Shift+A on Windows and Linux), paste the full text of `setup-prompt.md` and send it. The same works with Claude Code or another terminal agent.

The prompt sets limits for the agent: no `sudo`, no touching your Claude Code login, no reading the evaluator's private key, no decisions made on your behalf, and no real run. Launching a real port (step 5) stays with you.

To do it by hand, start below.

## Before you start

You need:

- **Rust**: install [rustup](https://rustup.rs); the repository's `rust-toolchain.toml` selects 1.100.1 for you.
- **Claude Code**: `claude --version` works in your terminal. This guide was checked against 2.1.353.
- **Git**: keeps the versions of each project. On macOS it comes with the command line tools (`xcode-select --install`); on Linux use the package manager.
- **A model you can use**, one of:
  - your own Claude Code login;
  - a model gateway that speaks the Anthropic API (this lets you use any model).
- **The tool you want to rewrite runs on this machine.** VeriPort collects the expected answers by running the reference software. If it cannot run, nothing can be verified.

## 1. Install VeriPort

Choose one of two ways.

### Option 1: download a prebuilt program

Download the archive for your platform from the [Releases page](https://github.com/AI4S-YB/VeriPort/releases):

| Platform | Platform in the file name | Status |
|---|---|---|
| macOS, Apple silicon | `aarch64-apple-darwin` | The whole workflow has run on this platform. There is no archive for Intel Macs |
| Linux, x86_64 | `x86_64-unknown-linux-musl` | Static release target. The local execution preview used `x86_64-unknown-linux-gnu` on Ubuntu |
| Linux, arm64 | `aarch64-unknown-linux-musl` | Same |
| Windows, x86_64 | `x86_64-pc-windows-msvc` (`.zip`) | Experimental desktop and CLI. See Windows desktop above |

Unpack it and put its `bin` on your `PATH`:

```bash
mkdir -p ~/opt && tar -xzf veriport-<version>-<platform>.tar.gz -C ~/opt
export PATH="$HOME/opt/veriport-<version>-<platform>/bin:$PATH"     # add it to ~/.zshrc to make it permanent
```

The unpacked directory is both the program and the Claude Code plugin, and `veriport` finds it on its own. You do **not** need the `VERIPORT_PLUGIN_DIR` of option 2. Wherever the rest of this guide writes `$VERIPORT_PLUGIN_DIR`, use the unpacked directory.

- On macOS a file downloaded with a browser is quarantined. Before the first run: `xattr -dr com.apple.quarantine ~/opt/veriport-<version>-<platform>`.
- The macOS (Apple silicon) and Windows x64 archives include the desktop app. For Linux and WSL, see the browser instructions above.
- The download saves you compiling VeriPort itself. A port produces Rust code, so the Rust from "Before you start" is still needed.

### Option 2: build from source

```bash
git clone https://github.com/AI4S-YB/VeriPort.git
cd VeriPort
cargo install --path crates/veriport-cli     # the veriport command
cargo install --path crates/veriport-ui      # optional: the desktop app, veriport-ui
```

`cargo install` puts the programs in `~/.cargo/bin`. From there they cannot find the plugin in the repository, so tell them where the source is. Add this line to `~/.zshrc` (or your shell's startup file), with the path of your clone:

```bash
export VERIPORT_PLUGIN_DIR="$HOME/src/VeriPort"
```

Check the install:

```bash
veriport --version
```

## 2. Set up Claude Code

> `veriport launch` drives [pi](https://pi.dev) by default, and pi needs none of this section: see **[Running VeriPort with pi](pi.md)**, then go on to step 3. This section is for Claude Code, which the desktop app and the web page use and which `--agent claude` selects on the command line.

VeriPort does not replace Claude Code: a port is a Claude Code session with the VeriPort plugin loaded. This step confirms three things: Claude Code works, a model works, and the plugin can be found.

### 2.1 Choose how to reach a model

**Option A: your own Claude Code login.** First check that it works without the interactive UI:

```bash
claude -p "say ok"
```

A one-line reply means it works. If you get an error (for example, the subscription you are logged in with cannot be used from the command line), run `/login` again inside `claude`, or use option B.

**Option B: a model gateway.** A gateway is a local or remote service that speaks the Anthropic API. VeriPort looks for one at `http://127.0.0.1:3425` by default.

- Different address: add `--gateway <address>` to each command.
- The gateway needs a key: set the environment variable `VERIPORT_GATEWAY_KEY`.
- The model and the gateway are passed only to the one process being launched, through environment variables, and that process uses its own Claude Code configuration directory inside the working directory. Your usual login, settings and plugins are neither brought in nor changed.

### 2.2 Let Claude Code find the plugin

- **Launching with `veriport launch`, the desktop app or the web page**: nothing to do. The launcher loads the plugin itself.
- **Using interactive Claude Code**: name the plugin directory when you start it.

  ```bash
  claude --plugin-dir "$VERIPORT_PLUGIN_DIR"
  ```

  Or install it permanently: inside Claude Code run `/plugin marketplace add AI4S-YB/VeriPort`, then `/plugin install veriport@veriport`.

The plugin's guard hook calls the `veriport` command. After step 1 it is on your `PATH`. When the hook cannot find it, it refuses every read and write inside a VeriPort project instead of silently allowing them.

### 2.3 Check everything

```bash
veriport doctor
```

A tick on `pi` or on `Claude Code` (one agent is enough), and ticks on the other three, mean you can go on:

```
✓ pi           1.4.0  /opt/homebrew/bin/pi
✓ Claude Code  2.1.353 (Claude Code)  ~/.local/bin/claude
✓ veriport     veriport 0.5.0  ~/.cargo/bin/veriport
✓ plugin dir   ~/src/VeriPort
✓ gateway      http://127.0.0.1:3425, 70 models
    deepseek/deepseek-flash
    …
```

- A cross on `plugin dir`: when installed from source, `VERIPORT_PLUGIN_DIR` is not set or does not point at the cloned repository; with a downloaded program, `veriport` was moved out of the unpacked directory on its own.
- A cross on `gateway`: ignore it with option A; with option B, start the gateway first.
- Write model names exactly as this list shows them.

To exclude models you do not want used, put this in `~/.config/veriport/launch.json`:

```json
{"blocked_models": ["some-model-name"]}
```

Excluded models are greyed out in the list, and neither the command line nor the app will launch them.

## 3. Set up the independent evaluator

You can develop, test and merge using public cases first. Have the independent environment and holdout data ready for submission. If you change evaluator settings after contract approval, review the lock scope and sync the evaluator as described in the [execution guide](execution-guide.md).

The verdict "meets the contract" only counts results signed by the evaluator. The evaluator holds the signing key and the holdout data, where the agents that write code cannot reach them. Without this step the workflow still runs, but the verdict cannot reach "meets the contract".

For a first test, **another directory on the same machine** is enough:

```bash
veriport keygen
```

It writes the private key to `~/.config/veriport/evaluator.key` and prints a public key. Put the public key in `~/.config/veriport/evaluator.yaml`:

```yaml
public_keys: ["<the public key printed above>"]
ssh: ""                                            # empty: the evaluator is on this machine
remote: "/Users/you/veriport-evaluator/{project}"  # the evaluator's directory, outside the agents' working directory
```

Every new project picks this up automatically. `{project}` is replaced with the project's directory name.

The two deployments give different guarantees:

| Deployment | Setting | Good for |
|---|---|---|
| Another directory on this machine | `ssh` empty | Trying it out and day-to-day development. The key and the holdout data are on the same machine as the agents, separated by the sandbox and the hook, which cannot stop a deliberately crafted command |
| Another server | `ssh: "eval@server"`, with `veriport keygen` run on the server | For restricted evaluation follow the [v2 guide](execution-guide.md). Separate physical hosts still require validation |

The configuration directory is `~/.config/veriport` by default. The environment variable `VERIPORT_HOME` moves it.

## 4. Replay the bundled example, without a model

Run this on Linux or macOS with Rust and Bash. It takes a few minutes without a model. The example uses a temporary local evaluator, exercises signing and checks the final `report --gate` exit status. Verify the remote deployment and isolation separately using the [execution guide](execution-guide.md).

```bash
examples/readstats/demo.sh /tmp/veriport-demo
```

It uses its own temporary evaluator and leaves your step 3 configuration alone. The last line gives the location of the report, which should begin with:

```
Verdict: meets the contract, pending researcher review
```

Look at the project the example leaves behind in the app (three pages: Run, Overview, Timeline):

```bash
veriport-ui /tmp/veriport-demo/project
```

## 5. Launch a real port

Pick an empty working directory. The model creates the project directory under it (usually named `<tool>-rs`). Have the reference tool's source or install method ready, and say where it is in your one sentence.

### 5.1 A trial run first, to check the connection

```bash
mkdir -p ~/ports
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust" --model <model>
```

With your own login, replace `--model <model>` with `--own-login`. These commands drive pi; add `--agent claude` to drive Claude Code instead.

The default is a **trial run**: the model can read and write files, but commands are not executed (with pi, only `veriport`'s own commands are), so the workflow stops early. It only confirms that the model, the gateway and the plugin all work, and ends within a minute or two.

### 5.2 The real run

```bash
veriport -C ~/ports launch --request "rewrite fastx_trimmer in Rust; the source is in ~/src/fastx_toolkit" \
  --model <model> --permission-mode bypassPermissions --max-hours 3
```

**`bypassPermissions` means the model runs commands without asking.** A port has to build and run the reference software, so only this mode can finish. Use it only in a directory and on a machine you are willing to hand over:

- In one real run, an agent cleaned up its own processes with `pkill -f <name>` and also ended other processes of the same user with similar names.
- The hook guards the files of a VeriPort project and the `veriport` command. It does not control what the model does outside the project.
- If you can, run it as a dedicated system user or on a dedicated machine.

Common options:

| Option | What it does |
|---|---|
| `--model` | Model of the main session, written as in the `veriport doctor` list |
| `--subagent-model` | Model of the role agents; defaults to the main session's model |
| `--own-login` | Bypass the gateway and use your own Claude Code login |
| `--max-hours` | Time limit, 3 hours by default; the process is ended when it is reached. 0 means no limit |
| `--role-minutes` | Time limit for one call of a role agent, 45 minutes by default; when it is reached the agent hands over what it has. 0 means no limit |
| `--parallel` | How many milestones are worked on at the same time, 2 by default; any number from 1 up. More finish sooner and use up the model quota faster |
| `--gateway` | Address of the gateway |

The run continues in the background after you close the terminal. To watch and stop it:

```bash
veriport -C ~/ports runs                  # the state of each run and what each role did most recently
veriport -C ~/ports runs stop <id>        # stop a run
```

### 5.3 The same in the app

```bash
veriport-ui ~/ports --launch     # the desktop app
veriport -C ~/ports web          # or in the browser (Linux, WSL, macOS)
```

On desktop, Setup and Models handle installation and configuration. Start, watch, stop and resume tasks on Tasks. *Delete…* next to a finished task shows what it left behind; what you choose goes to the trash, or only the build cache is deleted. Open Agent activity to review each role’s log and respond to command requests. Documents lets you read and change the contract and the specs. Overview and Timeline show project results and events; History shows the saved versions. Use the button at the bottom left to switch languages.

### 5.4 Or inside interactive Claude Code

```bash
cd ~/ports
claude --plugin-dir "$VERIPORT_PLUGIN_DIR"
```

Then type:

```
/veriport:port rewrite fastx_trimmer in Rust
```

Here Claude Code's own permission settings decide whether each command runs, and you can watch it step by step.

## 6. Three things only you can do during a run

No agent is allowed to do these for you, and saying so in the conversation does not count. What counts is what you record yourself: on the Decisions page of the app (6.1 and 6.3), or with commands you run in a terminal. Run the commands below in the project directory, or add `-C <project directory>`.

### 6.1 The first gate: is it worth rewriting?

After profiling, the tool judges whether the rewrite is worth doing. When the reference is still maintained and efficient enough, or a maintained faster implementation already exists, the workflow stops:

```bash
veriport worth                                        # the assessment and its evidence
veriport decide W --decision proceed --by "Your Name"  # rewrite it anyway
veriport decide W --decision stop --by "Your Name"     # do not
```

After deciding to proceed, launch again with the same `launch` command (in the app: *Continue the port*), and say in the sentence that the project already exists and work should continue from where `veriport/ledger.md` left off.

### 6.2 Prepare the holdout data

Holdout data are inputs no agent has seen during development. They test whether the implementation generalizes. The validator only states the requirements, in the project's `validation/holdout-request.md`: which input sets are needed, and the command that captures the reference result for each. Preparing the data is yours:

1. Make a staging directory outside the agents' working directory and copy the project's `references/` into it (the capture commands use the reference software in it).
2. Put each input set under `holdout/<dataset>/` in the staging directory, as requested. Do not copy from the project's development data.
3. In the staging directory, capture the reference results with the commands given in `holdout-request.md`. They look like this:

   ```bash
   veriport -C <staging directory> capture --input holdout/<dataset> --out holdout/oracle/<case> -- '<command that runs the reference software>'
   ```

   You do not need to run the `veriport seal` that the command suggests when it finishes.

4. Move the whole `holdout/` from the staging directory into the evaluator's directory (where `remote` in step 3 points).

Without holdout data the workflow still proceeds, but the holdout layer has no checks and the verdict cannot reach "meets the contract". This is where the one-sentence entry point is not yet fully unattended.

### 6.3 Decisions once the port agrees

When the implementation agrees with the reference, the report lists what is waiting for you. The tool only brings the implementation into agreement with the reference. Whether to fix the reference software's own problems, and whether to accept the advice, is your call:

```bash
veriport issue list        # issues in the reference software itself (R0001…)
veriport advice list       # advice after reproduction (A0001…)
veriport finding list      # findings (F0001…)

veriport decide R0001 --decision keep|fix|upstream --by "Your Name"
veriport decide A0001 --decision accept|decline --by "Your Name"
veriport decide F0001 --decision acceptable|reference-defect|bug --by "Your Name"
```

Pending decisions (Q1, Q2…, or QM3-1 for one raised while working on milestone M3) are listed in the project's `decisions/queue.md`; for those, `--decision` takes the option you choose.

## 7. Read the result

```bash
veriport status      # verdict, milestones, five layers, findings
veriport log         # the timeline: who did what and when, and what was blocked
veriport history     # the saved versions, see section 8
veriport report      # writes validation/REPORT.md and prints the verdict
veriport-ui <project directory>
```

When a directory holds several projects, the top of the page says which one you are looking at; click a name to switch. The app moves to the project of a new task by itself, except while you are on Decisions or History, or have unsaved changes on Documents, where it waits until you leave the page. A milestone shown as “merged, to be accepted” has been reviewed and merged, but its acceptance checks have not all passed.

There are six verdicts. They are computed from numbers and the state of the locks, never from what an agent says. The report's "Reasons the contract is not met" section is the list of what remains.

The command line prints English by default; `--lang zh` or `VERIPORT_LANG=zh` switches it. The report file follows the language of your request, and `veriport lang zh|en` sets it.

## 8. Look back, and go back

VeriPort saves a snapshot of the project with git after `init`, every `eval` and `submit`, every passed milestone, `approve` and `relock`. Agents do not have to do anything for this.

```bash
veriport history                    # the snapshots: id, time, why, result, files changed
veriport history --changes          # what changed since the last one
veriport history <id>               # the files changed in one; with two ids, between them
veriport history --regressions      # checks that used to pass and fail now, and what changed in between
veriport rollback <id> --dry-run    # what going back would change
veriport rollback <id>              # go back
```

The **History** page of the app and of `veriport web` shows the same list, with a *Roll back to this version* button that asks before it does anything.

- A rollback restores the implementation only (`src/`, `Cargo.toml`, `vendor/`, `tests/unit/` and whatever else the acceptance list counts as the implementation). The contract, the lock, sealed evidence, `decisions/`, findings and the event log stay as they are now. Milestones that had not passed in that snapshot no longer count as passed.
- Nothing is lost: the state before the rollback is saved first, and rolling back to that snapshot undoes it. Earlier evaluations no longer count, so run `veriport eval` afterwards. Stop a run that is working on the project first.
- When an evaluation breaks a check that used to pass, `veriport eval` and `veriport submit` say so, and the finding they create names the snapshot and the files changed since. The triager starts from there.
- Agents can read the history. They cannot roll back, rewrite it or delete it.
- The snapshots are commits on the branch `veriport-snapshots` of the project's own git repository, and nothing is pushed. A project that already is a repository keeps its branches and staged changes; a project inside a larger repository gets a repository of its own.
- Not in the snapshots: holdout data, `references/`, `target/`, run records, whatever `.gitignore` excludes, and files over 20 MB that are not part of the implementation.
- Without git, commands still work and say that no snapshot was made, but a run cannot be started. `VERIPORT_GIT` points VeriPort at a particular git program.

## Troubleshooting

**`veriport doctor` cannot find the plugin directory.** `VERIPORT_PLUGIN_DIR` is not set, or does not point at the repository directory that contains `.claude-plugin/`.

**Every read and write in the project is refused, with a message that the `veriport` command was not found.** The hook cannot find the program. Check that the directory holding `veriport` (`~/.cargo/bin`, or `bin` in the unpacked directory) is on your `PATH`.

**The run ends after a minute or two having done nothing.** That was a trial run. A real run needs `--permission-mode bypassPermissions`.

**The workflow stops after profiling.** The first gate judged the rewrite not recommended. See 6.1.

**The verdict stays "not met".** Read "Reasons the contract is not met" in the report. Common ones: the holdout data is not prepared yet (6.2); the code changed after the last independent evaluation and needs another `veriport submit`.

**The run reached its time limit.** The process is ended and the project stays as it was at that moment. Launch again with the same command and have it continue from `veriport/ledger.md`.

**You want to compare models on the same task.** Give each model its own working directory and keep everything else the same.

## How far this has been verified

- The whole workflow has run end to end on one 177-line AWK script, with five models over time. Larger tools have not been tried.
- The execution preview used Windows and an isolated Ubuntu guest on one computer. SSH, Linux bubblewrap, signed verification and Web API reconnection were exercised. See the [acceptance record](execution-acceptance.zh-CN.md) for limits.
- Steps in this guide that have not been tested:
  - Launching with your own Claude Code login (`--own-login`): every real run so far went through a model gateway.
  - Installing the plugin permanently (`/plugin marketplace add`), and a whole port inside interactive Claude Code (5.4).
  - Installing the desktop app with `cargo install`: the command line install was verified; the app has only been built with `cargo build`.
- Every known limitation is in the [detailed guide](guide.zh-CN.md) (Chinese).
