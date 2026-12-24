# decisions

Design decision records, one matter per file, file name `NNNN-short-title.md`, stating the background, the choice and the reason.

`queue.md` holds the pending decisions for the researcher, append-only. Which option the researcher chose is recorded by them in person running `veriport decide Q<n> --decision <option> --by name`;
until then the report counts it as "pending decision". An agent may go ahead with the default option for now, but cannot record the decision on the researcher's behalf, and must not write "the researcher has ruled" in the records either.

`reference/` holds issues in the reference software itself: suspected bugs that are reproduced as they are, hard-coded assumptions, behavior that does not match the documentation. Create them with `veriport issue new`,
stating the symptom, the evidence and the impact. They are not errors of the port, but they go into the final report as they are.

`advice/` holds advice for after reproduction: once the port agrees with the reference software, where it is worth doing better. Create it with `veriport advice new`, one file per item.
Every item must state its basis, and truthfully indicate whether the output still agrees with the reference software once it is done (`changes_results`).

`rulings.json` holds the researcher's decisions; it may only be written by the researcher in person, on the Decisions page of the app or by running `veriport decide` in a terminal. Agents cannot run this command, and cannot edit this file either:

- Issues (R ids): `keep` (stay consistent with the reference software), `fix` (correct it, deviating from the reference software), `upstream` (stay consistent and report it upstream).
- Advice (A ids): `accept`, `decline`.
- Findings (F ids): `acceptable`, `reference-defect`, `bug`. Whether a difference counts as "acceptable" or as a "reference defect" depends only on what is here; `bug` means the researcher has determined that it is a bug, and the class written in the file does not count.
- Pending decisions (Q ids): the option chosen, recorded as it is.

Decisions and `decided_by` written in the issue, advice and finding files do not count. Nor can `rulings.json` be read or written from commands: for who decided what, see `veriport finding list`, `veriport issue list`, `veriport advice list` and the report.
