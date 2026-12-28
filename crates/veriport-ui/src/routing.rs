//! Desktop project routing. SSH children live only as long as the selected
//! connection. Losing the tunnel never sends a cancellation.
use crate::*;
use veriport_core::{
    environment::{Host, Preset},
    hosted,
    inputs::Scope,
    jobs,
    panel::{self, Action, Reply, View},
};

pub struct Routing {
    pub dir: PathBuf,
    pub view: Result<View, String>,
    preset: String,
    alias: Entity<TextInput>,
    path: Entity<TextInput>,
    platform: String,
    parallel: Entity<TextInput>,
    evaluator: Entity<TextInput>,
    evidence: Entity<TextInput>,
    isolation: String,
    milestone: Entity<TextInput>,
    fixture: Entity<TextInput>,
    question: Entity<TextInput>,
    busy: bool,
    reply: Option<Reply>,
    offset: usize,
    error: String,
    tunnel: Option<hosted::Tunnel>,
}

fn text(input: &Entity<TextInput>, cx: &App) -> String {
    input.read(cx).text().trim().into()
}
fn optional(input: &Entity<TextInput>, cx: &App) -> Option<String> {
    Some(text(input, cx)).filter(|s| !s.is_empty())
}

impl Routing {
    pub fn new(dir: PathBuf, cx: &mut Context<Dashboard>) -> Self {
        let view = panel::view(&dir).map_err(|e| format!("{e:#}"));
        let info = view.as_ref().ok();
        let route = info.map(|v| v.route.clone()).unwrap_or_default();
        let host = route.scheduler.or(route.execution).unwrap_or_default();
        let evaluator = route.evaluator.unwrap_or_default();
        let mut make = |value: &str, hint: fn() -> &'static str| {
            cx.new(|cx| TextInput::new(value, false, hint, cx))
        };
        Self {
            dir,
            preset: route.preset,
            alias: make(&host.ssh, || t!("SSH alias", "SSH 别名")),
            path: make(&host.workdir, || {
                t!("Worker root or default", "服务根目录或 default")
            }),
            platform: host.platform,
            parallel: make(&host.parallel.to_string(), || "1–64"),
            evaluator: make(&evaluator.ssh, || {
                t!("SSH alias or project policy", "SSH 别名，留空按契约")
            }),
            evidence: make(&evaluator.workdir, || {
                t!("Evaluator root or default", "验收根目录或 default")
            }),
            isolation: route.profile.evaluation.sandbox,
            milestone: make(
                info.and_then(|v| v.branch.as_deref()).unwrap_or_default(),
                || t!("Milestone or blank for main", "里程碑，留空为主分支"),
            ),
            question: make("", || {
                t!("Optional question ID to await", "等待的问题编号，可留空")
            }),
            fixture: make("", || "tests/fixtures/…"),
            view,
            busy: false,
            reply: None,
            error: String::new(),
            offset: 0,
            tunnel: None,
        }
    }
    pub fn hosted(&self) -> bool {
        self.view
            .as_ref()
            .is_ok_and(|v| v.route.scheduler.is_some())
    }
    pub fn local_build(&self) -> bool {
        self.view.as_ref().is_ok_and(|v| v.local_build)
    }
    pub fn local_evaluator(&self) -> bool {
        self.view.as_ref().is_ok_and(|v| v.local_evaluator)
    }
    fn configure(&self, cx: &App) -> anyhow::Result<Action> {
        let current = &self
            .view
            .as_ref()
            .map_err(|s| anyhow::anyhow!(s.clone()))?
            .route;
        let server = self.preset == "hosted";
        let host = Host {
            ssh: text(&self.alias, cx),
            workdir: text(&self.path, cx),
            platform: self.platform.clone(),
            parallel: text(&self.parallel, cx).parse()?,
            ..if server {
                current.scheduler.clone()
            } else {
                current.execution.clone()
            }
            .unwrap_or_default()
        };
        let evaluator = Host {
            ssh: text(&self.evaluator, cx),
            workdir: text(&self.evidence, cx),
            ..current.evaluator.clone().unwrap_or_default()
        };
        let preset = Preset {
            preset: self.preset.clone(),
            scheduler: server.then_some(host.clone()),
            execution: (self.preset == "windows-linux").then_some(host),
            evaluator: (!server && !evaluator.ssh.is_empty()).then_some(evaluator),
            sandbox: self.isolation.clone(),
        };
        Ok(Action::Configure {
            preset: Box::new(preset),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Run the window in its own process to isolate preferences from other
    /// tests and from the installed app. No credential or remote host needed.
    #[gpui::test]
    fn select_worker_preview_and_switch_to_hosting(cx: &mut gpui::TestAppContext) {
        let Ok(base) = std::env::var("VP_ROUTING_UI_FIXTURE") else {
            let root = std::env::temp_dir().join(format!("vp-routing-{}", jobs::new_id().unwrap()));
            fs::create_dir(&root).unwrap();
            let home = root.join("home");
            fs::create_dir(&home).unwrap();
            fs::write(
                home.join("connection.json"),
                r#"{"base_url":"http://127.0.0.1:9","model":"test"}"#,
            )
            .unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "routing::tests::select_worker_preview_and_switch_to_hosting",
                    "--nocapture",
                ])
                .env("VP_ROUTING_UI_FIXTURE", &root)
                .env("VERIPORT_HOME", &home)
                .env_remove("VERIPORT_SERVICE")
                .output()
                .unwrap();
            fs::remove_dir_all(&root).unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        };
        let root = PathBuf::from(base);
        let project = root.join("project");
        let client = root.join("local-copy");
        fs::create_dir(&client).unwrap();
        veriport_core::template::init(&project, "test").unwrap();
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("src/main.rs"), "fn main(){}").unwrap();
        cx.update(input::bind_keys);
        let window =
            cx.add_window(|_, cx| Dashboard::new(project.clone(), Some(Tab::Setup), None, cx));
        cx.run_until_parked();
        window
            .update(cx, |this, _, cx| {
                this.routing.preset = "windows-linux".into();
                this.routing
                    .alias
                    .update(cx, |input, cx| input.set_text("fixture-worker", cx));
                this.route_task(Some(this.routing.configure(cx).unwrap()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |this, _, cx| {
                assert!(
                    !this.routing.local_build() && !this.routing.local_evaluator(),
                    "{}",
                    this.routing.error
                );
                this.go(Tab::Launch, cx);
                this.route_task(
                    Some(Action::Preview {
                        scope: Scope::Build,
                    }),
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |this, _, cx| {
                let reply = this
                    .routing
                    .reply
                    .as_ref()
                    .unwrap_or_else(|| panic!("{}", this.routing.error));
                assert!(reply.text.contains("src/main.rs") && reply.review.is_some());
                this.set_workdir(client.clone(), cx);
                this.sync_route(cx);
                assert!(this.routing.reply.is_none() && this.routing.local_build());
                this.go(Tab::Setup, cx);
                this.routing.preset = "hosted".into();
                this.routing
                    .alias
                    .update(cx, |field, cx| field.set_text("fixture-host", cx));
                this.route_task(Some(this.routing.configure(cx).unwrap()), cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |this, _, cx| {
                assert!(
                    this.routing.hosted() && this.routing.tunnel.is_none(),
                    "{}",
                    this.routing.error
                );
                this.go(Tab::Launch, cx);
                assert_eq!(fs::read_dir(client).unwrap().count(), 0);
            })
            .unwrap();
        cx.run_until_parked();
    }
}

impl Dashboard {
    pub fn sync_route(&mut self, cx: &mut Context<Self>) {
        let form = &mut self.routing;
        if self.dir != form.dir
            || (!form.busy
                && panel::view(&self.dir)
                    .map(|v| v.revision)
                    .map_err(|e| format!("{e:#}"))
                    != form
                        .view
                        .as_ref()
                        .map(|v| v.revision.clone())
                        .map_err(Clone::clone))
        {
            self.routing = Routing::new(self.dir.clone(), cx);
        } else if form.tunnel.as_mut().is_some_and(|t| !t.connected()) {
            form.tunnel = None;
            form.error = t!(
                "Disconnected. Reconnect to check the existing job ID.",
                "连接已断开，重新连接后可核对原任务编号。"
            )
            .into();
        }
    }

    fn route_task(&mut self, action: Option<Action>, cx: &mut Context<Self>) {
        let form = &mut self.routing;
        let Ok(view) = &form.view else { return };
        if form.busy || form.dir != self.dir {
            return;
        }
        let revision = view.revision.clone();
        let dir = self.dir.clone();
        let root = dir.clone();
        form.busy = true;
        form.reply = None;
        form.offset = 0;
        form.error.clear();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match action {
                        Some(command) => panel::execute(&root, &revision, command)
                            .map(|reply| (Some(reply), None)),
                        None => {
                            if panel::view(&root)?.revision != revision {
                                anyhow::bail!("project or scheduler changed")
                            }
                            let tunnel = hosted::connect(&root)?;
                            if panel::view(&root)?.revision != revision {
                                anyhow::bail!("project or scheduler changed")
                            }
                            Ok((None, Some(tunnel)))
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.dir != dir || this.routing.dir != dir || !this.routing.busy {
                    return;
                }
                this.routing.busy = false;
                this.sync_route(cx);
                match result {
                    Ok((reply, tunnel)) => {
                        if let Some(tunnel) = tunnel {
                            cx.open_url(&tunnel.link);
                            this.routing.tunnel = Some(tunnel);
                        }
                        this.routing.reply = reply;
                    }
                    Err(e) => this.routing.error = format!("{e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn route_run(&mut self, unit: bool, cx: &mut Context<Self>) {
        let form = &self.routing;
        let queue = form.hosted() || form.view.as_ref().is_ok_and(|v| v.server);
        match jobs::new_id() {
            Ok(id) => self.route_task(
                Some(Action::Run {
                    id,
                    unit,
                    milestone: if queue {
                        optional(&form.milestone, cx)
                    } else {
                        None
                    },
                    question: if queue {
                        optional(&form.question, cx)
                    } else {
                        None
                    },
                }),
                cx,
            ),
            Err(e) => {
                self.routing.error = e.to_string();
                cx.notify();
            }
        }
    }

    fn route_editor(&self, view: &View, cx: &mut Context<Self>) -> Div {
        let form = &self.routing;
        let mut presets = vec![
            ("local", t!("Local", "本机")),
            ("windows-linux", t!("Build on Linux", "Linux 远程构建")),
        ];
        if !view.server && !view.project {
            presets.push(("hosted", t!("Server scheduler", "服务器托管")));
        }
        let choose = segmented(
            presets
                .into_iter()
                .enumerate()
                .map(|(index, (key, label))| {
                    segment(("execution-preset", index), label, form.preset == key).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if this.routing.preset == key || this.routing.busy {
                                return;
                            }
                            this.routing.preset = key.into();
                            this.routing
                                .alias
                                .update(cx, |field, cx| field.set_text("", cx));
                            this.routing
                                .path
                                .update(cx, |field, cx| field.set_text("default", cx));
                            this.routing.reply = None;
                            cx.notify();
                        }),
                    )
                }),
        );
        let pair = |a: &Entity<TextInput>, b: &Entity<TextInput>| {
            div()
                .flex()
                .gap_3()
                .child(div().flex_1().min_w_0().child(a.clone()))
                .child(div().flex_1().min_w_0().child(b.clone()))
        };
        let server = form.preset == "hosted";
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(field(t!("Preset", "预设"), choose));
        if form.preset != "local" {
            let platform = segmented(
                ["linux", "linux-x86_64", "linux-aarch64"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, key)| {
                        segment(("execution-platform", i), key, form.platform == key).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.routing.platform = key.into();
                                cx.notify();
                            }),
                        )
                    }),
            );
            content = content
                .child(field(
                    if server {
                        t!("Schedule on", "调度主机")
                    } else {
                        t!("Build on", "构建主机")
                    },
                    pair(&form.alias, &form.path),
                ))
                .child(field(
                    t!("Platform", "执行平台"),
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .items_center()
                        .child(platform)
                        .when(!server, |row| {
                            row.child(muted(t!("Parallel", "并发上限")))
                                .child(div().w(px(64.)).child(form.parallel.clone()))
                        }),
                ));
        }
        if server {
            content=content.child(muted(t!("Choose an empty folder for a new copy. Configure build and evaluation on the server.","首次取回请用空目录。请在服务器项目中配置构建和验收主机。")));
        } else {
            let isolation = segmented(
                [
                    ("required", t!("Require sandbox", "必须有沙箱")),
                    ("none", t!("Site isolation runner", "专用机隔离服务")),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (key, label))| {
                    segment(("execution-isolation", i), label, form.isolation == key).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.routing.isolation = key.into();
                            cx.notify();
                        }),
                    )
                }),
            );
            content=content
                .child(field(t!("Evaluate on","独立验收"),pair(&form.evaluator,&form.evidence)))
                .child(field(t!("Isolation","隔离方式"),isolation))
                .child(muted(t!("Use a separate evaluator account. The approved contract, key and isolation probe still apply.","请使用独立验收账号。验收仍须满足已批准的契约、签名身份和隔离实测要求。")));
        }
        content.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    primary(
                        "save-routing",
                        t!("Save for this folder", "保存当前目录配置"),
                        !form.busy,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        match this.routing.configure(cx) {
                            Ok(command) => this.route_task(Some(command), cx),
                            Err(e) => {
                                this.routing.error = e.to_string();
                                cx.notify();
                            }
                        }
                    })),
                )
                .child(muted(t!(
                    "Saving resets path approvals. Credentials stay in OpenSSH.",
                    "保存后需重新授权路径。凭据由 OpenSSH 管理。"
                ))),
        )
    }

    pub fn route_card(&self, setup: bool, cx: &mut Context<Self>) -> Div {
        let form = &self.routing;
        let mut body = card().p_5().gap_3().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(mono(short_path(&self.dir)).flex_1().min_w_0().truncate())
                .child(
                    pill("route-folder", t!("Change folder…", "切换目录…"), false)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_workdir(cx))),
                ),
        );
        let view = match &form.view {
            Ok(v) => v,
            Err(error) => return body.child(note(error.clone(), RED)),
        };
        let client = form.hosted();
        let queue = client || view.server;
        let mut header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(heading(view.summary.clone()).flex_1().min_w_0());
        if let Some(branch) = &view.branch {
            header = header.child(badge(branch.clone(), BLUE));
        }
        if setup {
            header = header.child(
                pill("probe-roles", t!("Check connections", "检测连接"), false).on_click(
                    cx.listener(|this, _, _, cx| this.route_task(Some(Action::Check), cx)),
                ),
            );
        } else {
            header = header.child(
                pill("configure-roles", t!("Configure", "环境配置"), false)
                    .on_click(cx.listener(|this, _, _, cx| this.go(Tab::Setup, cx))),
            );
        }
        body = body.child(header);
        if setup {
            body = body.child(self.route_editor(view, cx));
        }
        if client {
            let mut connection = div().flex().flex_wrap().items_center().gap_2().child(
                primary(
                    "hosted-connect",
                    if form.tunnel.is_some() {
                        t!("Reconnect to Web", "重新连接 Web")
                    } else {
                        t!("Connect to Web", "连接服务器 Web")
                    },
                    !form.busy,
                )
                .on_click(cx.listener(|this, _, _, cx| this.route_task(None, cx))),
            );
            if form.tunnel.is_some() {
                connection = connection.child(
                    pill("hosted-disconnect", t!("Disconnect", "断开连接"), false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if !this.routing.busy {
                                this.routing.tunnel = None;
                                cx.notify();
                            }
                        }),
                    ),
                );
            }
            body = body.child(connection.child(note(
                t!(
                    "Disconnecting leaves jobs running on the server.",
                    "断开连接后，已提交的任务仍在服务器上运行。"
                ),
                BLUE,
            )));
        }
        if queue {
            body = body.child(field(
                t!("Queue", "调度队列"),
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(form.milestone.clone()))
                    .child(div().flex_1().min_w_0().child(form.question.clone())),
            ));
        }
        let action = |id: &'static str, label: &'static str, op: Action| {
            pill(id, label, false)
                .on_click(cx.listener(move |this, _, _, cx| this.route_task(Some(op.clone()), cx)))
        };
        let mut commands = div().flex().items_center().flex_wrap().gap_2();
        if client {
            commands = commands
                .child(
                    pill("checkout-copy", t!("Check out sources", "取回源码"), false).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.route_task(
                                Some(Action::Checkout {
                                    milestone: optional(&this.routing.milestone, cx),
                                }),
                                cx,
                            );
                        }),
                    ),
                )
                .child(action(
                    "review-copy",
                    t!("Preview upload", "预览上传"),
                    Action::Preview {
                        scope: Scope::Sources,
                    },
                ))
                .child(action(
                    "push-copy",
                    t!("Push sources", "提交源码"),
                    Action::Push,
                ));
        } else if view.project {
            if view.route.execution.is_some() {
                if setup {
                    body = body.child(field(
                        t!("Reference", "参考任务"),
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().min_w_0().child(form.fixture.clone()))
                            .child(
                                pill("preview-input", t!("Capture files", "预览采集"), false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.route_task(
                                            Some(Action::Preview {
                                                scope: Scope::Capture(text(
                                                    &this.routing.fixture,
                                                    cx,
                                                )),
                                            }),
                                            cx,
                                        );
                                    })),
                            )
                            .when(!queue, |row| {
                                row.child(div().w(px(135.)).child(form.milestone.clone()))
                            })
                            .child(
                                pill(
                                    "preview-validation",
                                    t!("Validation files", "预览验证"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.route_task(
                                            Some(Action::ValidatePreview {
                                                milestone: text(&this.routing.milestone, cx),
                                            }),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    ));
                    commands = commands
                        .child(action(
                            "review-bench",
                            t!("Benchmark files", "预览基准测试"),
                            Action::Preview {
                                scope: Scope::Bench,
                            },
                        ))
                        .child(action(
                            "review-dry",
                            t!("Probe files", "预览探测输入"),
                            Action::Preview {
                                scope: Scope::DryRun,
                            },
                        ));
                }
                commands = commands
                    .child(action(
                        "review-build",
                        t!("Build files", "预览构建文件"),
                        Action::Preview {
                            scope: Scope::Build,
                        },
                    ))
                    .child(action(
                        "review-test",
                        t!("Test files", "预览测试文件"),
                        Action::Preview { scope: Scope::Test },
                    ))
                    .child(action(
                        "review-development",
                        t!("Development files", "预览开发文件"),
                        Action::Preview {
                            scope: Scope::Development,
                        },
                    ));
            }
            if view.route.evaluator.is_some() {
                commands = commands.child(action(
                    "review-eval",
                    t!("Evaluation files", "预览验收文件"),
                    Action::Preview {
                        scope: Scope::Evaluation,
                    },
                ));
            }
            commands = commands
                .child(action(
                    "preview-audit",
                    t!("Migration preview", "体检与迁移预览"),
                    Action::Audit,
                ))
                .child(action(
                    "preview-recovery",
                    t!("Recovery preview", "恢复预览"),
                    Action::Recovery,
                ));
        }
        if view.project || client {
            body = body.child(commands);
        }
        if !setup && (view.project || client) {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        primary("route-build", t!("Build", "编译"), !form.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.route_run(false, cx))),
                    )
                    .child(
                        primary(
                            "route-test",
                            if queue {
                                t!("Queue build and test", "排队编译并测试")
                            } else {
                                t!("Unit tests", "单元测试")
                            },
                            !form.busy,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.route_run(true, cx))),
                    )
                    .child(action(
                        "refresh-jobs",
                        t!("Refresh jobs", "刷新任务"),
                        Action::Jobs,
                    )),
            );
        }
        if form.busy {
            return body.child(muted(t!("Working…", "正在处理…")));
        }
        if !form.error.is_empty() {
            body = body.child(note(form.error.clone(), RED));
        }
        let Some(reply) = &form.reply else {
            return body;
        };
        let mut result = div()
            .id("route-result")
            .max_h(px(340.))
            .overflow_y_scroll()
            .bg(rgb(FIELD))
            .rounded_md()
            .p_3()
            .flex()
            .flex_col()
            .gap_2();
        for (idx, row) in reply.jobs.iter().enumerate() {
            let id = row.id.clone();
            let cancel = id.clone();
            let mut status = div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(mono(id.clone()))
                        .child(muted(row.label.clone())),
                )
                .child(
                    pill(
                        ("view-job", idx),
                        t!("Status and logs", "状态与日志"),
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.route_task(
                            Some(Action::Status {
                                id: id.clone(),
                                cancel: false,
                            }),
                            cx,
                        )
                    })),
                );
            if row.active {
                status = status.child(
                    pill(("cancel-job", idx), t!("Cancel job", "取消任务"), false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.route_task(
                                Some(Action::Status {
                                    id: cancel.clone(),
                                    cancel: true,
                                }),
                                cx,
                            )
                        }),
                    ),
                );
            }
            result = result.child(status);
        }
        const PAGE: usize = 100;
        let lines = reply
            .text
            .lines()
            .skip(form.offset)
            .take(PAGE)
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            result = result.child(mono(lines.join("\n")).flex_none());
        }
        body = body.child(result);
        let mut footer = div().flex().items_center().flex_wrap().gap_2();
        let count = reply.text.lines().count();
        if count > PAGE {
            if form.offset > 0 {
                footer = footer.child(pill("prev-log", t!("Previous", "上一页"), false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.routing.offset = this.routing.offset.saturating_sub(PAGE);
                        cx.notify();
                    }),
                ));
            }
            footer = footer.child(muted(format!(
                "{}–{} / {}",
                form.offset + 1,
                (form.offset + PAGE).min(count),
                count
            )));
            if form.offset + PAGE < count {
                footer = footer.child(pill("next-log", t!("Next", "下一页"), false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.routing.offset += PAGE;
                        cx.notify();
                    }),
                ));
            }
        }
        if let Some((scope, review, _)) = &reply.review {
            footer = footer
                .child(action(
                    "authorize-review",
                    t!("Authorize these paths", "授权清单中的路径"),
                    Action::Authorize {
                        scope: scope.clone(),
                        review: review.clone(),
                    },
                ))
                .child(muted(t!(
                    "Later edits may be sent to this destination.",
                    "后续修改也可发送到本次目标。"
                )));
        }
        for (i, (relative, line, column)) in panel::diagnostics(&reply.text)
            .into_iter()
            .take(4)
            .enumerate()
        {
            let label = format!("{relative}:{line}:{column}");
            footer = footer.child(pill(("open-diagnostic", i), label, false).on_click(
                cx.listener(move |this, _, _, cx| {
                    match panel::diagnostic_path(&this.dir, &relative) {
                        Ok(file) => cx.open_with_system(&file),
                        Err(e) => {
                            this.routing.error = e.to_string();
                            cx.notify();
                        }
                    }
                }),
            ));
        }
        body.child(footer.child(
            pill("close-route-output", t!("Close details", "收起详情"), false).on_click(
                cx.listener(|this, _, _, cx| {
                    this.routing.reply = None;
                    cx.notify();
                }),
            ),
        ))
    }
}
