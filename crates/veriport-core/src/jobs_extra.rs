//! Client-side validation and publication of cross-check and benchmark results.
//! The worker never decides a local finding ID or destination path.
use super::*;
use crate::{bench, crosscheck, findings};

#[derive(Serialize, Deserialize)]
pub(super) struct Issue {
    pub source: String,
    pub title: String,
    pub milestone: String,
    pub affected: u64,
    pub total: u64,
    pub dataset: String,
    pub repro: String,
    pub detail: String,
}

pub(crate) fn dry_run(
    project: &Project,
    only: &[String],
    seed: u64,
    samples: usize,
) -> Result<Vec<crosscheck::DryRun>> {
    let state = send(
        project,
        Task::DryRun {
            only: only.to_vec(),
            seed,
            samples,
        },
        None,
        None,
        false,
    )?;
    state.verified()?;
    Ok(serde_json::from_value(state.result)?)
}

pub(crate) fn bench(project: &Project, options: bench::Options) -> Result<bench::Record> {
    let state = send(
        project,
        Task::Bench {
            only: options.only.to_owned(),
            repeat: options.repeat,
            skip_baselines: options.skip_baselines,
        },
        None,
        None,
        false,
    )?;
    state.verified()?;
    let record: bench::Record = serde_json::from_value(state.result)?;
    ensure!(
        record.version == 2
            && record.candidate
                == attest::candidate_hash(
                    &project.root,
                    &checks::candidate(&project.root)?.sources
                )?
            && record.inputs == bench::fingerprint(project)?,
        "benchmark inputs changed"
    );
    let ids: BTreeSet<_> = bench::load(&project.root)?
        .into_iter()
        .map(|b| b.id)
        .filter(|id| options.only.is_empty() || options.only.contains(id))
        .collect();
    ensure!(
        ids.len() == record.benches.len()
            && ids == record.benches.iter().map(|b| b.id.clone()).collect(),
        "unexpected benchmark scope"
    );
    bench::save(project, &record)?;
    for item in &record.benches {
        (options.progress)(item);
    }
    Ok(record)
}

pub(crate) fn crosscheck(
    project: &Project,
    options: crosscheck::Options,
) -> Result<crosscheck::Record> {
    let task = Task::Crosscheck {
        seed: options.seed,
        count: options.count,
        only: options.only.clone(),
        sandbox: options.sandbox,
        minimize: options.minimize,
    };
    let state = send(project, task, options.peer.as_deref(), None, false)?;
    state.verified()?;
    let (dir, local) = load(project, &state.id)?;
    let (mut record, issues): (crosscheck::Record, Vec<Issue>) =
        serde_json::from_value(state.result)?;
    let sources = checks::candidate(&project.root)?.sources;
    ensure!(
        record.version == 2
            && record.candidate == attest::candidate_hash(&project.root, &sources)?
            && record.seed == options.seed
            && record.contract == attest::contract_hash(project)?
            && record.evidence == inputs::evidence_hash(project)?,
        "cross-check snapshot mismatch"
    );
    match (options.peer, record.peer.as_mut()) {
        (Some(peer), Some(info)) => {
            ensure!(
                info.candidate == attest::candidate_hash(&peer, &sources)?,
                "peer changed during cross-check"
            );
            info.path = fs::canonicalize(peer)?.to_string_lossy().into_owned();
        }
        (None, None) => {}
        _ => bail!("unexpected peer"),
    }
    let sealed = lock::load(project)?.evidence;
    let probes = crosscheck::load_where(&project.root, |path| sealed.contains_key(path))?;
    let ids: BTreeSet<_> = probes
        .iter()
        .filter(|p| {
            if options.only.is_empty() {
                !local.request.skip.contains(&p.milestone)
            } else {
                options.only.contains(&p.id)
            }
        })
        .map(|p| p.id.clone())
        .collect();
    ensure!(
        ids.len() == record.probes.len()
            && ids == record.probes.iter().map(|p| p.id.clone()).collect(),
        "unexpected cross-check scope"
    );
    record.complete = ids.len() == probes.len();
    record.now_passing.clear();
    let stage = storage::Scratch::new(project.root.parent().context("missing parent")?)?;
    if !state.artifacts.is_empty() {
        for path in state.artifacts.keys() {
            ensure!(
                path.starts_with("tests/regression/xc-")
                    && issues
                        .iter()
                        .any(|i| path.starts_with(&format!("{}/", i.repro))),
                "unexpected reproduction"
            );
            inputs::public(path)?;
        }
        inputs::extract(
            &fs::read(dir.join("artifacts.tar"))?,
            &stage.0,
            Some(&state.artifacts),
        )?;
    }
    let _publishing = project.exclusive("crosscheck")?;
    fresh(project, &local)?;
    let existing = findings::load_all(project)?;
    for tally in &mut record.probes {
        let probe = probes.iter().find(|probe| probe.id == tally.id).context("unknown probe")?;
        let covered = tally.covered(probe);
        record.complete &= covered;
        tally.findings.clear();
        let prefix = format!("crosscheck:{}/", tally.id);
        let active: Vec<_> = issues
            .iter()
            .filter(|item| item.source.starts_with(&prefix))
            .collect();
        for item in &active {
            if existing
                .iter()
                .any(|f| f.source == item.source && f.is_open())
            {
                continue;
            }
            let slug = item
                .repro
                .strip_prefix(&format!("tests/regression/xc-{}-", tally.id))
                .context("unexpected regression path")?;
            ensure!(
                !slug.is_empty()
                    && slug.bytes().all(|b| b.is_ascii_digit())
                    && item.milestone == tally.milestone,
                "invalid reproduction details"
            );
            let where_to = format!("{}-{}", item.repro, &state.id[..8]);
            let target = storage::check_path(&project.root, &where_to)?;
            ensure!(!target.try_exists()?, "existing regression retained");
            fs::create_dir_all(target.parent().context("reproduction path")?)?;
            fs::rename(storage::check_path(&stage.0, &item.repro)?, target)?;
            let path = findings::create(project, &item.title, findings::Class::Untriaged)?;
            let mut text = fs::read_to_string(&path)?;
            for (key, value) in [
                ("source", json!(item.source)),
                ("milestone", json!(item.milestone)),
                ("affected", json!(item.affected)),
                ("total", json!(item.total)),
                ("dataset", json!(item.dataset)),
                ("repro", json!(where_to)),
            ] {
                text = findings::set_field(&text, key, &value.to_string());
            }
            let text = findings::under_symptom(&text, &item.detail.replace(&item.repro, &where_to));
            storage::atomic(&path, text.as_bytes())?;
            tally.findings.push(
                path.file_stem()
                    .context("finding path")?
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        record.now_passing.extend(
            existing
                .iter()
                .filter(|f| {
                    covered && f.is_open()
                        && f.source.starts_with(&prefix)
                        && !active.iter().any(|item| item.source == f.source)
                })
                .map(|f| f.id.clone()),
        );
        (options.progress)(tally);
    }
    crosscheck::save(project, &record)?;
    Ok(record)
}
