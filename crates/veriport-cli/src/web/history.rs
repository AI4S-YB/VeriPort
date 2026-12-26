//! “历史”页要的 JSON：快照、每份改了哪些文件、退回会动什么。

use anyhow::Result;
use serde_json::{json, Value};
use veriport_core::history::{self, Change, Kind, Snapshot};
use veriport_core::Project;

/// 最多给多少份快照、每份最多列多少个文件。
const SNAPSHOTS: usize = 200;
const FILES: usize = 300;

fn files(changes: &[Change]) -> Value {
    let rows: Vec<Value> = changes.iter().take(FILES).map(|change| json!({"mark": change.mark(), "path": change.path, "lines": change.lines_text(), "own": change.implementation})).collect();
    json!({"text": history::changes_text(changes), "rows": rows, "more": changes.len().saturating_sub(FILES)})
}

fn snapshot(snapshot: &Snapshot) -> Value {
    let color = match (&snapshot.result, snapshot.kind) {
        (Some(result), _) if result.ok() => "green",
        (Some(_), _) => "red",
        (None, Kind::Milestone) => "green",
        (None, Kind::Rollback | Kind::BeforeRollback) => "amber",
        _ => "gray",
    };
    json!({
        "id": snapshot.id,
        "short": history::short(&snapshot.id),
        "when": snapshot.when(),
        "title": snapshot.title(),
        "color": color,
        "skipped": snapshot.skipped,
        "files": files(&snapshot.changes),
    })
}

pub fn list(project: &Project) -> Value {
    let read = || -> Result<Value> {
        let unsaved = history::unsaved(project)?;
        let snapshots = history::list(project, SNAPSHOTS)?;
        Ok(json!({
            "problem": "",
            "unsaved": unsaved.as_deref().map(files),
            // 和最新的快照比，实现有没有动过：没动过就不用退回到它。
            "edited": unsaved.is_some_and(|changes| changes.iter().any(|change| change.implementation)),
            "rows": snapshots.iter().map(snapshot).collect::<Vec<_>>(),
        }))
    };
    read().unwrap_or_else(|error| json!({"problem": format!("{error:#}"), "unsaved": null, "edited": false, "rows": []}))
}

pub fn preview(project: &Project, id: &str) -> Result<Value> {
    let plan = history::preview(project, id)?;
    Ok(json!({"files": files(&plan.changes), "count": plan.changes.len(), "withdrawn": plan.withdrawn}))
}
