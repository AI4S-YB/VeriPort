// Environment controls share their commands and validation with the desktop.
// Keep unsaved forms and review IDs scoped to the exact project and route.
"use strict";

function environmentForm() {
  const env = S.environment;
  if (ui.routing?.revision !== env.revision || ui.routing.dir !== S.dir) {
    const { execution, scheduler, evaluator, profile, preset } = env.route;
    const primaryHost = scheduler || execution;
    ui.routing = {
      dir: S.dir, revision: env.revision, preset, busy: false,
      alias: primaryHost?.ssh || "", path: primaryHost?.workdir || "default",
      evaluator: evaluator?.ssh || "", evidence: evaluator?.workdir || "default",
      isolation: profile.evaluation.sandbox, milestone: env.branch || "", question: "", fixture: "",
      platform: primaryHost?.platform || "linux", parallel: primaryHost?.parallel || 2,
    };
  }
  return ui.routing;
}

async function environmentAction(action) {
  const form = environmentForm();
  if (form.busy) return;
  form.busy = true;
  form.reply = null;
  render();
  const { dir, revision } = form;
  const result = await act("environment", { dir, revision, action });
  form.busy = false;
  if (S.dir === dir && S.environment && (revision === S.environment.revision || ["configure", "checkout"].includes(action.op))) {
    environmentForm().reply = result;
  }
  render();
}

function environmentControls(setup) {
  const env = S.environment;
  if (!env) return h("div.card.red", S.environmentError);
  const form = environmentForm();
  const { route, server } = env;
  const client = !!route.scheduler;
  const queue = client || server;
  const { reply, busy } = form;
  const update = (values) => { Object.assign(form, values); render(); };
  const input = (key, label) => h("input", { type: "text", "data-key": key, value: form[key], placeholder: label, "aria-label": label, spellcheck: "false", autocomplete: "off", oninput: (event) => update({ [key]: event.target.value }) });
  const button = (label, op, extra) => pill(label, () => environmentAction({ op, ...extra }), { disabled: busy });
  const preview = (label, scope) => button(label, "preview", { scope });
  const run = (unit) => {
    const milestone = queue ? form.milestone.trim() || null : null;
    const question = queue ? form.question.trim() || null : null;
    const id = [...crypto.getRandomValues(new Uint8Array(16))].map((byte) => byte.toString(16).padStart(2, "0")).join("");
    environmentAction({ op: "run", unit, id, milestone, question });
  };
  const choose = (preset) => update({ preset, alias: "", path: "default", reply: null });
  const save = () => {
    const scheduler = form.preset === "hosted";
    const worker = { ...(scheduler ? route.scheduler : route.execution), ssh: form.alias.trim(), workdir: form.path.trim(), platform: form.platform, parallel: Number(form.parallel) };
    const evaluator = { ...route.evaluator, ssh: form.evaluator.trim(), workdir: form.evidence.trim() };
    const preset = { preset: form.preset, scheduler: scheduler ? worker : null, execution: form.preset === "windows-linux" ? worker : null,
      evaluator: !scheduler && evaluator.ssh ? evaluator : null, sandbox: form.isolation };
    environmentAction({ op: "configure", preset });
  };
  const choices = [["local", T("Local", "本机")], ["windows-linux", T("Linux via SSH", "Linux 远程构建")]];
  if (!server && !env.project) choices.push(["hosted", T("Server scheduler", "服务器托管")]);
  // A reply is a snapshot. Keep the selected job, but use the current server
  // state as polling advances the queue and confirms cancellations.
  const recent = server ? S.scheduled || [] : [];
  const rows = reply?.jobs?.length
    ? reply.jobs.map(row => recent.find(job => job.id === row.id) || row)
    : setup ? [] : recent;
  const review = reply?.review;
  return h("div.card.big.routing", { "data-key": "environment-" + env.revision },
    h("div.row.wrap.route-heading", h("h2.grow", env.summary), badge(env.branch || (env.project ? "main" : T("Workspace", "工作目录")), "gray"),
      setup ? button(T("Check connections", "检测连接"), "check") : pill(T("Configure", "环境配置"), () => go("setup"))),
    h("div.row", h("span.mono.grow.cut", { title: S.dir }, S.dirShort),
      setup && !server && pill(T("Change folder…", "切换目录…"), () => openFolders(S.workdir))),
    setup && h("div.col",
      field(T("Preset", "预设"), segments(choices, form.preset, choose)),
      form.preset !== "local" && field(form.preset === "hosted" ? T("Schedule on", "调度主机") : T("Build on", "构建主机"),
        h("div.route-fields", input("alias", T("SSH alias", "SSH 别名")), input("path", T("Worker root or default", "服务根目录或 default")))),
      form.preset !== "local" && field(T("Platform", "执行平台"), h("div.row.wrap",
        segments(["linux", "linux-x86_64", "linux-aarch64"].map((s) => [s, s]), form.platform, (platform) => update({ platform })),
        form.preset === "windows-linux" && h("label.row", T("Parallel", "并发上限"), h("div.route-count", input("parallel", "1–64"))))),
      form.preset === "hosted"
        ? h("div.note.blue", T("Choose an empty directory for a new copy. Use the desktop or veriport hosted connect to open the server interface.", "新副本请选择空目录。用桌面连接或 veriport hosted connect 打开服务器界面。"))
        : [field(T("Evaluate on", "独立验收"), h("div.route-fields", input("evaluator", T("SSH alias or project policy", "SSH 别名，留空按契约")), input("evidence", T("Evaluator root or default", "验收根目录或 default")))),
          field(T("Isolation", "隔离方式"), segments([["required", T("Require sandbox", "必须有沙箱")], ["none", T("Site isolation runner", "专用机隔离服务")]], form.isolation, (isolation) => update({ isolation }))),
          h("div.muted", T("The approved policy, signing key and isolation probe still apply. Use a separate evaluator account.", "仍需满足已批准的契约、签名身份和隔离实测要求。请为验收服务使用独立账号。"))],
      h("div.row.wrap", primary(T("Save for this folder", "保存到当前目录的配置"), save, !busy),
        h("span.muted", T("Saving resets path approvals. Credentials stay in OpenSSH.", "保存后需重新授权路径。凭据由 OpenSSH 管理。")))),
    h("div.col.close",
      client && h("div.note.blue", T("Disconnecting leaves scheduled work running. Close the SSH tunnel to disconnect.", "断开连接后服务器继续调度。关闭 SSH 隧道即可断开。")),
      server && h("div.note.blue", T("Work continues here after you disconnect. Check jobs before retrying.", "断开后任务仍在此服务器运行。重试前先核对原任务。")),
      queue && field(T("Queue", "调度队列"), h("div.route-fields", input("milestone", T("Milestone or blank for main", "里程碑，留空为主分支")), input("question", T("Optional question ID to await", "等待的问题编号，可留空")))),
      setup && route.execution && field(T("Reference", "参考任务"), h("div.route-fields",
          input("fixture", "tests/fixtures/…"),
          button(T("Preview capture", "预览采集"), "preview", { scope: { capture: form.fixture.trim() } }),
          !queue && input("milestone", T("Milestone ID", "里程碑编号")),
          button(T("Preview validation", "预览验证"), "validate-preview", { milestone: form.milestone.trim() }))),
      h("div.row.wrap",
        setup && route.execution && [preview(T("Benchmark files", "预览基准测试"), "bench"), preview(T("Probe files", "预览探测输入"), "dry-run")],
        server && route.execution && button(T("Preview branch files", "预览分支文件"), "branch-files", { milestone: form.milestone.trim() }),
        client && [button(T("Check out sources", "取回源码"), "checkout", { milestone: form.milestone.trim() || null }), preview(T("Preview upload", "预览上传"), "sources"), button(T("Push sources", "提交源码"), "push")],
        !client && route.execution && [preview(T("Build files", "预览构建文件"), "build"), preview(T("Test files", "预览测试文件"), "test"), preview(T("Development files", "预览开发文件"), "development")],
        !client && route.evaluator && preview(T("Evaluation files", "预览验收文件"), "evaluation"),
        !client && env.project && button(T("Migration preview", "体检与迁移预览"), "audit"),
        !client && env.project && button(T("Recovery preview", "恢复预览"), "recovery")),
      !setup && (env.project || client) && h("div.row.wrap",
        primary(T("Build", "编译"), () => run(false), !busy),
        primary(queue ? T("Queue build and test", "排队编译并测试") : T("Unit tests", "单元测试"), () => run(true), !busy),
        button(T("Refresh jobs", "刷新任务"), "jobs"))),
    busy && h("div.muted", { role: "status" }, T("Working…", "正在处理…")),
    S.scheduleError && h("div.note.red", S.scheduleError),
    rows.map(({ id, label, active }) => h("div.row.wrap.route-job", { "data-key": id },
      h("div.grow", h("div.mono", id), h("div.muted", label)),
      button(T("Status and logs", "状态与日志"), "status", { id, cancel: false }),
      active && pill(T("Cancel job", "取消任务"), () => confirm(T("Cancel this job on the server?", "确认取消服务器上的这项任务？")) && environmentAction({ op: "status", id, cancel: true }), { disabled: busy }))),
    reply?.text && h("pre.route-output", { tabindex: 0 }, reply.text),
    review && h("div.row.wrap", primary(T("Authorize these paths", "授权清单中的路径"), () => environmentAction(review[2] ? { op: "branch-files", milestone: review[2], review: review[1] } : { op: "authorize", scope: review[0], review: review[1] }), !busy),
      h("div.muted", T("Future changes to these paths can be sent to this destination.", "这些路径后续的内容变更也可发送到本次目标。"))),
    reply && pill(T("Close details", "收起详情"), () => update({ reply: null })));
}
