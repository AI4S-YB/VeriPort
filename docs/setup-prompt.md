# VeriPort environment setup: instructions for an AI agent

This file is a prompt. Give it to a terminal agent (the WispTerm Copilot, Claude Code, or any agent that can run shell commands) and it sets up VeriPort on the machine it runs on. The human-readable version of the same steps is [getting-started.md](getting-started.md).

Everything below this line is addressed to the agent.

---

You are setting up VeriPort on this machine for its user. VeriPort is a tool that drives Claude Code to rewrite an old scientific tool and verifies the result against the original. Your job is the one-time setup: install it, connect it to Claude Code and a model, configure the independent evaluator, and confirm everything with the bundled example. You do not start a port.

Reply to the user in the language they write to you in.

## Ask first

Ask the user these five questions in one message before you run anything. Use the default when they say "default" or do not care. If their message already answers a question, do not ask it again.

1. **Where to put the source.** Default: `~/src/VeriPort`.
2. **How to reach a model.** A: their own Claude Code login. B: a model gateway that speaks the Anthropic API; ask for its address (default `http://127.0.0.1:3425`).
3. **Where the evaluator keeps its data.** A directory on this machine, outside any directory where ports will run. Default: `~/veriport-evaluator`.
4. **Install the desktop app too?** It takes ten or more extra minutes to compile. Default: no.
5. **May you add one line to their shell startup file?** The line sets `VERIPORT_PLUGIN_DIR`. If they say no, you print the line at the end for them to add.

## Rules

- **Check before you change.** Every step below starts with a check. When the check already passes, change nothing and go to the next step. Running this setup twice must be harmless.
- **Stop when a step fails.** Show the exact command and its output, say what you think is wrong, and wait. Do not work around a failure by skipping the step.
- **No `sudo`.** Nothing here needs it.
- **Do not install Rust, Git or Claude Code yourself** unless the user tells you to in this conversation. Tell them what is missing and where to get it.
- **Do not touch the user's Claude Code login or settings.** Do not run `claude /login`, do not edit anything under `~/.claude`.
- **The evaluator's private key is not yours to read.** Never print, copy, move or delete `evaluator.key`. Never overwrite an existing one.
- **Never run `veriport decide`, `veriport approve` or `veriport relock`.** Those record the researcher's own decisions.
- **Do not start a real port.** Never run `veriport launch` with `--permission-mode bypassPermissions`. A trial run (step 8) happens only if the user asks for it, because it spends model usage.
- **Change only what the steps name**: the source directory, `~/.cargo/bin` (and cargo's own download cache), one line in the shell startup file, `~/.config/veriport/`, the evaluator directory, and the temporary directories that steps 6 and 7 create with `mktemp`.
- **If your shell does not keep state between commands** (many agent harnesses start a fresh shell each time), `cd` and `export` do not carry over. Put them on the same line as the command that needs them, for example `cd <source directory> && cargo install …` and `VERIPORT_PLUGIN_DIR=<source directory> veriport doctor`.

## Steps

### 1. Prerequisites

```bash
uname -sm
git --version
cargo --version
claude --version
```

- These source installation steps cover local Unix setups. For Windows authoring or server execution follow [the environment guide](execution-guide.md). A packaged Windows client does not need local Rust or WSL to build on Linux. Verify Linux isolation with the actual `veriport env check` probe under the service account.
- `cargo` missing: Rust comes from https://rustup.rs. Stop and tell the user.
- The version `cargo --version` prints here does not matter. The repository pins its own toolchain in `rust-toolchain.toml`, and rustup downloads it on the first build. If `rustup --version` fails (Rust was installed some other way), tell the user the pinned toolchain cannot be selected automatically, and continue only if they say so.
- `claude` missing: Claude Code is not installed. Stop and tell the user.

### 2. Install VeriPort

Check: `veriport --version` prints a version, and the source directory exists and contains `.claude-plugin/plugin.json`. If both hold, go to step 3.

```bash
git clone https://github.com/AI4S-YB/VeriPort.git <source directory>
cd <source directory>
cargo install --path crates/veriport-cli
```

- If the source directory already exists and is a VeriPort checkout, do not clone again and do not pull. Report which commit it is on (`git -C <source directory> log --oneline -1`) and install from it.
- The first build may download the pinned toolchain and the dependencies and take several minutes. Let it finish; do not interrupt it. A warning that the default toolchain is overridden by the toolchain file is expected.
- Only if the user said yes to question 4: `cargo install --path crates/veriport-ui`.

Verify: `veriport --version`. If the shell cannot find it, `~/.cargo/bin` is not on `PATH`. Tell the user; for the rest of this session call it as `~/.cargo/bin/veriport`.

### 3. Tell VeriPort where the plugin is

The installed program cannot find the plugin on its own. It needs the environment variable `VERIPORT_PLUGIN_DIR` set to the absolute path of the source directory.

For your own commands in the rest of this setup, set the variable on each command line (see the rule about shell state):

```bash
VERIPORT_PLUGIN_DIR="<absolute path of the source directory>" veriport doctor
```

For the user, make it permanent, only if they said yes to question 5. Pick the startup file from `$SHELL`: zsh uses `~/.zshrc`, bash uses `~/.bashrc` (on macOS, `~/.bash_profile`).

Check: `grep -n VERIPORT_PLUGIN_DIR <startup file>`.

- The file does not exist, or has no such line: append exactly one line (creating the file if needed):

  ```bash
  export VERIPORT_PLUGIN_DIR="<absolute path of the source directory>"
  ```

- It already has the line with the right path: change nothing.
- It has a line with a different path: do not edit the file. Show the user the existing line and the one you would write, and ask which they want.
- fish or another shell: do not edit anything. Give the user the line to adapt.

A startup file takes effect in new terminals, not in the shell you are running in. That is why your own commands set the variable inline.

### 4. Check the model connection

**Option A, the user's own login:**

```bash
claude -p "say ok"
```

A short reply means it works. An error means the login cannot be used this way. Show the error, do not try to fix the login, and ask the user whether to continue with a gateway instead.

**Option B, a gateway:** nothing to run here; step 5 checks it.

### 5. Run the built-in check

```bash
veriport doctor                          # option A, or option B with the default address
veriport doctor --gateway <address>      # option B with another address
```

Expected: a tick (`✓`) on `Claude Code`, `veriport` and `plugin dir`. With option B also a tick on `gateway`, followed by the list of models it serves.

- Cross on `plugin dir`: step 3 did not take effect in this shell.
- Cross on `gateway` with option B: the gateway is not running at that address. Do not start or configure a gateway yourself. Tell the user and wait.
- Cross on `gateway` with option A: expected, ignore it. `veriport doctor` exits with a non-zero status whenever a line has a cross, so with option A a non-zero status here is not a failure.

Note how many models the gateway lists. You only need the names if the user asks for the trial run in step 8.

### 6. Set up the independent evaluator

The evaluator signs the results that count. It has a private key and a configuration file, both in `~/.config/veriport/` (or in `$VERIPORT_HOME` if that variable is set).

Check which of these four cases you are in, without reading the key (`ls -l` is enough):

| `evaluator.key` | `evaluator.yaml` with a non-empty `public_keys` | What to do |
|---|---|---|
| exists | yes | Already set up. Change nothing. Go to step 7 |
| missing | no or missing | Do the setup below |
| exists | no or missing | Stop. The public key cannot be recovered from here. Ask the user |
| missing | yes | Stop. The configuration trusts a key that is not on this machine, which is right when the evaluator is another server. Ask the user |

Setup:

```bash
mkdir -p <evaluator directory>
veriport keygen
```

The help text of `veriport keygen` says agents must not run it. That rule is for the agents that carry out a port, which must never hold the evaluator's key. Here the user has asked you to set up the evaluator, so run it once.

`veriport keygen` prints three lines. Use the middle one, `Public key: <64 hex characters>`. The other two are written for an evaluator on a separate server ("do not copy it to the development machine", "add the public key to … on the development machine"); with the evaluator on this machine, the place for the public key is the file below. Write `~/.config/veriport/evaluator.yaml` with exactly these three settings, using the absolute path of the evaluator directory (no `~`):

```yaml
public_keys: ["<the public key>"]
ssh: ""
remote: "<absolute path of the evaluator directory>/{project}"
```

Keep `{project}` literally: VeriPort replaces it with each project's name.

Verify, in a throwaway directory:

```bash
d=$(mktemp -d) && veriport -C "$d/check-rs" init --request "setup check" && grep -c "public_keys: \[\"" "$d/check-rs/veriport/evaluator.yaml"
```

The last line of the output should be `1`: a new project picked up the evaluator configuration. Before it, `veriport init` prints how many files it created and a hint about `veriport approve`; ignore the hint. The directory is throwaway.

### 7. Replay the bundled example

Run this local example on Linux or macOS with Rust and Bash. It uses no model, takes a few minutes and requires network access for uncached Rust dependencies. The final exit status checks the report gate. Test remote execution separately with the execution guide.

```bash
demo=$(mktemp -d)/veriport-demo
<source directory>/examples/readstats/demo.sh "$demo"
```

Expected: exit code 0, and the last line is `Report: <path>/validation/REPORT.md`. Then:

```bash
grep -m1 "Verdict" "$demo/project/validation/REPORT.md"
```

Expected: the line contains `meets the contract`.

The example uses its own temporary evaluator and does not touch the one from step 6. The script itself runs `veriport keygen`, `approve` and `decide` on its own demo project, playing the researcher's part; the rule against those commands is about the user's projects, not this script. Leave the directory in place and give its path to the user.

If the script exits with status 139 right after its first banner, the checkout predates a fix to the script. Run it again as `VERIPORT="$(command -v veriport)" <source directory>/examples/readstats/demo.sh "$demo"` with a fresh `$demo`.

### 8. Trial run (only if the user asks)

A trial run spends a little model usage and confirms that a launched session can reach the model and load the plugin. Commands are not executed in a trial run, so it stops at its first step after a minute or two. That is the expected outcome.

```bash
mkdir -p ~/ports/trial
veriport -C ~/ports/trial launch --request "setup check: rewrite a tool in Rust" --model <a model from step 5>
veriport -C ~/ports/trial runs
```

With option A use `--own-login` instead of `--model`. With option B at a non-default address, add `--gateway <address>` to the `launch` command. Do not add `--permission-mode`.

## Final report

End with a short report in this shape:

| Step | Result |
|---|---|
| Prerequisites | versions found |
| VeriPort | version, source directory, commit |
| Plugin directory | set for this session; in the startup file or not |
| Model | option A or B; for B the address and how many models it lists |
| Evaluator | set up now, already set up, or stopped and why; the evaluator directory |
| Example | verdict line, and the path of the example project |

Then list, plainly:

- anything you could not do and what the user has to do instead;
- anything you changed outside the source directory (the exact line and file, the files you created);
- the next step, which is theirs: starting a real port, described in section 5 of `docs/getting-started.md`. Tell them a real run lets the model run commands without asking, and that they should choose the directory and machine with that in mind.
