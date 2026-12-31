//! Parse Rust syntax so comments, ordinary output strings and test modules
//! cannot by themselves trigger a production data dependency.
use super::{Action, Inspection, Signal};
use syn::{
    spanned::Spanned,
    visit::{self, Visit},
    Attribute, Expr, Item, Lit, Meta,
};

fn test_only(attrs: &[Attribute]) -> bool {
    fn needs_test(meta: &Meta) -> bool {
        if meta.path().is_ident("test") {
            return true;
        }
        let Meta::List(list) = meta else { return false };
        list.path.is_ident("all")
            && list
                .parse_args_with(
                    syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|conditions| conditions.iter().any(needs_test))
    }
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg") && a.parse_args::<Meta>().is_ok_and(|m| needs_test(&m)))
    })
}

fn path_constructor(expr: &Expr) -> bool {
    let Expr::Path(p) = expr else { return false };
    let mut parts = p.path.segments.iter().rev();
    parts
        .next()
        .is_some_and(|method| method.ident == "new" || method.ident == "from")
        && parts
            .next()
            .is_some_and(|ty| ty.ident == "Path" || ty.ident == "PathBuf")
}

fn path_argument(expr: &Expr) -> bool {
    let Expr::Path(p) = expr else { return false };
    path_constructor(expr)
        || p.path.segments.last().is_some_and(|name| {
            matches!(
                name.ident.to_string().as_str(),
                "read"
                    | "read_dir"
                    | "read_to_string"
                    | "open"
                    | "metadata"
                    | "canonicalize"
                    | "try_exists"
                    | "exists"
                    | "read_link"
            )
        })
}

fn literal(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(s) => match &s.lit {
            Lit::Str(text) => Some(text.value()),
            _ => None,
        },
        Expr::Reference(r) => literal(&r.expr),
        Expr::Paren(p) => literal(&p.expr),
        Expr::MethodCall(c) if c.method == "join" => {
            let suffix = literal(c.args.first()?)?;
            Some(format!(
                "{}/{}",
                literal(&c.receiver).unwrap_or_default(),
                suffix
            ))
        }
        Expr::Call(c) if path_constructor(&c.func) => literal(c.args.first()?),
        Expr::Macro(m) if m.mac.path.is_ident("concat") || m.mac.path.is_ident("format") => {
            let list = m
                .mac
                .parse_body_with(
                    syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated,
                )
                .ok()?;
            if m.mac.path.is_ident("format") {
                literal(list.first()?)
            } else {
                // Preserve boundaries around unknown values such as env!.
                Some(
                    list.iter()
                        .map(|part| literal(part).unwrap_or_else(|| "?".into()))
                        .collect(),
                )
            }
        }
        _ => None,
    }
}

struct Scan<'a> {
    path: &'a str,
    report: &'a mut Inspection,
}
impl Scan<'_> {
    fn check(&mut self, value: &str, span: proc_macro2::Span) {
        let norm = format!("/{}/", value.replace('\\', "/").to_ascii_lowercase());
        let hit = [
            "/tests/fixtures/",
            "/tests/oracle/",
            "/tests/acceptance/",
            "/holdout/",
            "/veriport/branch.json/",
            "/validation/attestations/",
        ]
        .into_iter()
        .find(|p| norm.contains(p));
        let Some(folder) = hit else {
            if ["/mnt/", "/home/", "/users/"].iter().any(|prefix| {
                norm.starts_with(&format!("/{prefix}")) || norm.contains(&format!(":{prefix}"))
            }) && !self.report.signals.iter().any(|s| {
                s.code == "host_path" && s.evidence.starts_with(&format!("{}:", self.path))
            }) {
                self.report.signals.push(Signal {
                    code: "host_path",
                    action: Action::Repair,
                    owner: "triager",
                    evidence: format!("{}:{}", self.path, span.start().line),
                    explanation: t!(
                        "A literal path resembles a local user's directory or mount. Portability needs checking.",
                        "代码中的固定路径看起来指向本机用户目录或挂载点，换台机器可能失效。"
                    ),
                    next: t!(
                        "Check whether this is a required default or a path tied to the development machine.",
                        "核实这是约定的默认值，还是对开发机的依赖。"
                    ),
                    verify: t!(
                        "Repeat the same input with a different working directory and user home.",
                        "更换工作目录和用户主目录后，用相同输入复测。"
                    ),
                });
            }
            return;
        };
        let evidence = format!(
            "{}:{} · {}",
            self.path,
            span.start().line,
            folder.trim_matches('/')
        );
        if self.report.signals.iter().any(|s| s.evidence == evidence) {
            return;
        }
        self.report.signals.push(Signal {
            code: "test_dependency",
            action: Action::Pause,
            owner: "implementer",
            evidence,
            explanation: t!(
                "Production code references test data or verification metadata. Results may depend on the test directory.",
                "生产代码引用测试数据或验证元数据。换个目录运行可能得到不同结果。"
            ),
            next: t!(
                "Remove the dependency and use real inputs. Leave the tests and expected outputs intact.",
                "移除这项依赖，使用用户实际传入的输入，保留测试和预期输出。"
            ),
            verify: t!(
                "Run in a clean directory without fixtures. Rerun supervise and eval before merging.",
                "在没有测试目录的干净环境复测，再运行 supervise 和 eval 后合并。"
            ),
        });
    }
}
impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_item(&mut self, item: &'ast Item) {
        let attrs = match item {
            Item::Const(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::Macro(i) => &i.attrs,
            _ => return visit::visit_item(self, item),
        };
        if !test_only(attrs) {
            visit::visit_item(self, item)
        }
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if !test_only(&f.attrs) {
            visit::visit_impl_item_fn(self, f)
        }
    }
    fn visit_expr(&mut self, e: &'ast Expr) {
        match e {
            Expr::MethodCall(call) if call.method == "join" => {
                if let Some(s) = literal(e) {
                    self.check(&s, call.method.span());
                }
            }
            Expr::Call(c) if path_argument(&c.func) => {
                if let Some(s) = c.args.first().and_then(literal) {
                    self.check(&s, c.span());
                }
            }
            _ => {}
        }
        visit::visit_expr(self, e);
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if m.path.is_ident("include")
            || m.path.is_ident("include_str")
            || m.path.is_ident("include_bytes")
        {
            if let Ok(e) = m.parse_body::<Expr>() {
                if let Some(s) = literal(&e) {
                    self.check(&s, m.span());
                }
            }
        }
    }
}

pub(super) fn inspect(path: &str, source: &[u8], report: &mut Inspection) {
    let parsed = std::str::from_utf8(source)
        .map_err(|_| 1usize)
        .and_then(|text| syn::parse_file(text).map_err(|e| e.span().start().line));
    match parsed {
        Ok(file) => {
            report.scanned_files += 1;
            if !test_only(&file.attrs) {
                Scan { path, report }.visit_file(&file);
            }
        }
        Err(line) => report.signals.push(Signal {
            code: "unparsed_rust",
            action: Action::Repair,
            owner: "implementer",
            evidence: format!("{path}:{line}"),
            explanation: t!(
                "The source scanner could not parse this file.",
                "源代码扫描器未能解析此文件。"
            ),
            next: t!(
                "Check the syntax or generated source manually.",
                "请单独检查语法或生成的源码。"
            ),
            verify: t!("Build and repeat the inspection.", "重新构建并复查。"),
        }),
    }
}
