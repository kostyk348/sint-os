//! sint-engine — EAFAR: детерминированный цикл Spec2Artifact (ТЗ §1.1, §2).
//!
//! Конечный автомат:
//! ```text
//! SPEC → DRAFT → ORACLE_CHECK → (PASS) → ACCEPTED
//!                      │ (FAIL)
//!                      ▼
//!                HOMEO_RESET → (Continue/Tighten)  → DRAFT
//!                            → (Branch{width})     → DRAFT×width
//!                            → (Escalate{tier})    → ESCALATE → DRAFT
//!                            → (Abort / бюджет)    → REJECTED
//! ```
//! Каждый переход — сообщение в append-only .eml-ваулт с BLAKE3-цепочкой;
//! каждое решение регулятора детерминировано относительно потока наблюдений.

use std::fmt;
use std::time::Instant;

use sint_actors::{ActorError, ActorOutput, GenRequest, HistoryItem, Role, Worker};
use sint_brev::{Node, PatchError, PatchErrorKind};
use sint_contracts::Contract;
use sint_eml::{Body, Bus, MetricsSnapshot, Part, SintMessage, SintState, Vault, VaultError};
use sint_homeo::{Regulator, RegulatorState, Tabu};
use sint_oracles::{
    run_argv, ArtifactFile, Candidate, OracleEnv, Sieve, SieveResult, Stage, Verdict,
};
use sint_slicer::build_slice;

/// Вердикт прогона.
#[derive(Clone, Debug)]
pub enum RunVerdict {
    Accepted,
    BudgetExhausted(String),
    Rejected(String),
}

impl fmt::Display for RunVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunVerdict::Accepted => write!(f, "ACCEPTED"),
            RunVerdict::BudgetExhausted(r) => write!(f, "BUDGET_EXHAUSTED ({r})"),
            RunVerdict::Rejected(r) => write!(f, "REJECTED ({r})"),
        }
    }
}

/// Параметры прогона.
#[derive(Clone, Debug)]
pub struct RunOptions {
    /// Жёсткий лимит среза контекста, байт (DSO-Slicer).
    pub max_ctx_bytes: usize,
    /// Куда записать принятый артефакт (если нужно).
    pub out_dir: Option<std::path::PathBuf>,
    /// Печатать прогресс в stderr.
    pub progress: bool,
    /// Запускать Refiner после первого прохода оракулов.
    pub with_refiner: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            max_ctx_bytes: 6000,
            out_dir: None,
            progress: false,
            with_refiner: false,
        }
    }
}

/// Набор воркеров (каскад: индекс = уровень эскалации).
pub struct Workers {
    pub mutators: Vec<Box<dyn Worker>>,
    pub adversary: Option<Box<dyn Worker>>,
    pub refiner: Option<Box<dyn Worker>>,
}

/// Запись журнала оракулов (для CLI/GUI/отчёта).
#[derive(Clone, Debug)]
pub struct OracleLogEntry {
    pub attempt: u32,
    pub candidate: u32,
    pub stage: String,
    pub pass: bool,
    pub summary: String,
}

/// Итог прогона.
#[derive(Clone, Debug)]
pub struct RunSummary {
    pub run_id: String,
    pub contract_id: String,
    pub verdict: RunVerdict,
    pub attempts: u32,
    pub tokens: u64,
    pub elapsed_ms: u64,
    pub artifact_path: Option<String>,
    /// Валидность BLAKE3-цепочки ваулта в конце прогона.
    pub chain_ok: bool,
    pub log: Vec<OracleLogEntry>,
}

#[derive(Debug)]
pub enum EngineError {
    Vault(VaultError),
    NoWorkers,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Vault(e) => write!(f, "ваулт: {e}"),
            EngineError::NoWorkers => write!(f, "нет ни одного воркера-мутатора"),
        }
    }
}
impl std::error::Error for EngineError {}
impl From<VaultError> for EngineError {
    fn from(e: VaultError) -> Self {
        EngineError::Vault(e)
    }
}

// Поля output/tokens_used заполняются для отладки дампом, но не читаются
// в пайплайне — пускаем сознательно.
#[allow(dead_code)]
struct CandEval {
    output: ActorOutput,
    brev_raw: Option<String>,
    patch_bytes: Vec<u8>,
    files: Result<Vec<ArtifactFile>, PatchError>,
    result: Option<SieveResult>,
    actor_err: Option<ActorError>,
    tokens_used: u64,
}

impl CandEval {
    fn pass(&self) -> bool {
        self.result.as_ref().map_or(false, |r| !r.failed)
    }
    fn loss(&self) -> f64 {
        self.result.as_ref().map_or(1.0, |r| r.loss())
    }
}

/// Движок прогона.
pub struct Engine {
    pub contract: Contract,
    pub vault: Vault,
    pub bus: Bus,
    pub opts: RunOptions,
    tabu: Tabu,
    regulator_cfg: Regulator,
    reg: RegulatorState,
    mutators: Vec<Box<dyn Worker>>,
    refiner: Option<Box<dyn Worker>>,
    tier: usize,
    files: Vec<ArtifactFile>,
    history: Vec<HistoryItem>,
    last_error: Option<String>,
    tokens_total: u64,
    pending_beam: u32,
    started: Instant,
    step: u64,
}

impl Engine {
    /// Создать движок: ваулт + SPEC-сообщение с контрактом.
    pub fn new(
        contract: Contract,
        workers: Workers,
        base_dir: &std::path::Path,
        opts: RunOptions,
    ) -> Result<Engine, EngineError> {
        if workers.mutators.is_empty() {
            return Err(EngineError::NoWorkers);
        }
        let run_id = new_run_id(&contract.id);
        let vault = Vault::create(base_dir, &run_id)?;
        let mut eng = Engine {
            contract,
            vault,
            bus: Bus::new(),
            opts,
            tabu: Tabu::new(),
            regulator_cfg: Regulator::default(),
            reg: Regulator::default().new_state(),
            mutators: workers.mutators,
            refiner: workers.refiner,
            tier: 0,
            files: Vec::new(),
            history: Vec::new(),
            last_error: None,
            tokens_total: 0,
            pending_beam: 1,
            started: Instant::now(),
            step: 0,
        };
        let mut msg = SintMessage::new(
            eng.contract.id.clone(),
            SintState::Spec,
            None,
            vec![Part::text("text/x-brev", eng.contract.raw_brev.clone())],
        );
        eng.vault.append(&mut msg)?;
        Ok(eng)
    }

    fn emit(
        &mut self,
        state: SintState,
        parts: Vec<Part>,
        metrics: Option<MetricsSnapshot>,
    ) -> Result<String, VaultError> {
        self.step += 1;
        let last_id = self.vault.last().map(|m| m.message_id.clone());
        let mut msg = SintMessage::new(self.contract.id.clone(), state, last_id, parts);
        msg.metrics = metrics;
        self.vault.append(&mut msg)
    }

    fn artifact_content(&self) -> Option<&str> {
        self.files
            .iter()
            .find(|f| f.path == self.contract.artifact.path)
            .map(|f| f.content.as_str())
    }

    fn snapshot(&self, loss: f64) -> MetricsSnapshot {
        let s = self.reg.snapshot(loss, self.tokens_total, self.step);
        MetricsSnapshot {
            loss: s.loss,
            drift: s.drift,
            temperature: s.temperature,
            tokens: s.tokens,
            step: s.step,
        }
    }

    /// Полный прогон цикла до ACCEPTED / REJECTED / бюджета.
    pub fn run(&mut self) -> RunSummary {
        self.started = Instant::now();
        let contract = self.contract.clone();
        let max_steps = contract.budget.max_steps;
        let max_seconds = contract.budget.max_seconds;
        let max_tokens = contract.budget.max_tokens;
        let mut attempts: u32 = 0;
        let mut log: Vec<OracleLogEntry> = Vec::new();
        let verdict: RunVerdict = loop {
            // ---------- Бюджет ----------
            if attempts >= max_steps {
                break RunVerdict::BudgetExhausted(format!("max_steps={max_steps} достигнут"));
            }
            if self.started.elapsed().as_secs() >= max_seconds {
                break RunVerdict::BudgetExhausted(format!("max_seconds={max_seconds} достигнут"));
            }
            if self.tokens_total >= max_tokens {
                break RunVerdict::BudgetExhausted(format!("max_tokens={max_tokens} достигнут"));
            }
            attempts += 1;
            let width = self.pending_beam.max(1);
            self.pending_beam = 1;

            // ---------- DRAFT: генерация кандидатов ----------
            let hist_snapshot = self.history.clone();
            let last_err = self.last_error.clone();
            let slice_text = build_slice(
                &contract,
                self.artifact_content(),
                last_err.as_deref(),
                &self.tabu,
                self.opts.max_ctx_bytes,
            )
            .render();
            if self.opts.progress {
                eprintln!(
                    "[sint] попытка {attempts}: DRAFT (beam={width}, tier={})",
                    self.tier
                );
            }

            let mut evals: Vec<CandEval> = Vec::new();
            for i in 0..width {
                let req = GenRequest {
                    role: Role::Mutator,
                    contract: &contract,
                    context: &slice_text,
                    attempt: attempts,
                    history: &hist_snapshot,
                    beam: width,
                };
                let idx = self.tier.min(self.mutators.len().saturating_sub(1));
                let w = &mut *self.mutators[idx];
                let t0 = w.tokens();
                let out = w.act(&req);
                let used = w.tokens().saturating_sub(t0);
                self.tokens_total += used;

                // DRAFT-сообщение на каждого кандидата.
                self.step += 1;
                let last_id = self.vault.last().map(|m| m.message_id.clone());
                let mut draft = match &out {
                    Ok(ActorOutput::Nodes(nodes)) => {
                        let raw = sint_brev::patch::print_nodes(nodes);
                        SintMessage::new(
                            contract.id.clone(),
                            SintState::Draft,
                            last_id,
                            vec![Part::text("text/x-brev", raw.clone())],
                        )
                    }
                    Ok(ActorOutput::Notes(note)) => SintMessage::new(
                        contract.id.clone(),
                        SintState::Draft,
                        last_id,
                        vec![Part::text("text/x-sint-note", note.clone())],
                    ),
                    Err(e) => SintMessage::new(
                        contract.id.clone(),
                        SintState::Draft,
                        last_id,
                        vec![Part::text("text/x-sint-error", e.to_string())],
                    ),
                };
                draft.metrics = Some(self.snapshot(0.0));
                let _ = self.vault.append(&mut draft);
                self.bus.publish(format!(
                    "{{\"event\":\"draft\",\"attempt\":{attempts},\"candidate\":{}}}",
                    i + 1
                ));

                let ev = match out {
                    Err(e) => CandEval {
                        output: ActorOutput::Notes(String::new()),
                        brev_raw: None,
                        patch_bytes: Vec::new(),
                        files: Err(PatchError::new(PatchErrorKind::InvalidOp, "нет вывода")),
                        result: None,
                        actor_err: Some(e),
                        tokens_used: used,
                    },
                    Ok(o) => {
                        let (raw, patch_bytes, nodes) = match &o {
                            ActorOutput::Nodes(nodes) => (
                                Some(sint_brev::patch::print_nodes(nodes)),
                                sint_brev::patch::print_nodes(nodes).into_bytes(),
                                Some(nodes.clone()),
                            ),
                            ActorOutput::Notes(n) => (None, n.clone().into_bytes(), None),
                        };
                        let files = match &nodes {
                            Some(nodes) => apply_nodes(&self.files, nodes),
                            None => Err(PatchError::new(
                                PatchErrorKind::InvalidOp,
                                "актор вернул заметку вместо патча",
                            )),
                        };
                        CandEval {
                            output: o,
                            brev_raw: raw,
                            patch_bytes,
                            files,
                            result: None,
                            actor_err: None,
                            tokens_used: used,
                        }
                    }
                };
                evals.push(ev);
            }

            // ---------- ORACLE_CHECK: оценка кандидатов ----------
            let mut results: Vec<CandEval> = Vec::new();
            for (i, mut ev) in evals.into_iter().enumerate() {
                let cand_no = (i + 1) as u32;
                match &ev.files {
                    Err(pe) => {
                        let v = Verdict {
                            stage: Stage::Syntax,
                            oracle_id: "patch-apply".into(),
                            pass: false,
                            summary: format!("патч неприменим: {pe}"),
                            detail: None,
                            cost_ms: 0,
                        };
                        let r = SieveResult {
                            verdicts: vec![v],
                            failed: true,
                        };
                        self.record_candidate(&contract, attempts, cand_no, &ev, &r, &mut log);
                        ev.result = Some(r);
                        results.push(ev);
                    }
                    Ok(files) => {
                        let r = self.sieve_candidate(
                            &contract,
                            ev.brev_raw.as_deref(),
                            &ev.patch_bytes,
                            &files,
                        );
                        self.record_candidate(&contract, attempts, cand_no, &ev, &r, &mut log);
                        ev.result = Some(r);
                        results.push(ev);
                    }
                }
            }

            // ---------- Выбор лучшего (beam) ----------
            results.sort_by(|a, b| {
                b.pass().cmp(&a.pass()).then(
                    a.loss()
                        .partial_cmp(&b.loss())
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
            });
            let best = results.remove(0);

            // История провалов по всем кандидатам.
            for ev in &results {
                let summary = ev
                    .actor_err
                    .as_ref()
                    .map(|e| e.to_string())
                    .or_else(|| ev.result.as_ref().and_then(|r| r.fail_summary()))
                    .unwrap_or_else(|| "кандидат отклонён".into());
                self.history.push(HistoryItem {
                    attempt: attempts,
                    stage: "CANDIDATE".into(),
                    summary: short(&summary, 300),
                });
            }

            // ---------- ACCEPTED ----------
            if best.pass() {
                let r = best.result.as_ref().expect("результат есть");
                self.files = best.files.clone().expect("файлы есть");
                // ---------- Refiner (опционально) ----------
                if self.opts.with_refiner {
                    if let Some(mut refiner) = self.refiner.take() {
                        self.refine(&contract, &mut refiner, r, &mut log, attempts);
                        self.refiner = Some(refiner);
                    }
                }
                self.emit_accepted(&contract, r);
                if self.opts.progress {
                    eprintln!("[sint] попытка {attempts}: ACCEPTED");
                }
                break RunVerdict::Accepted;
            }

            // ---------- HOMEO_RESET ----------
            let fail_summary = best
                .actor_err
                .as_ref()
                .map(|e| e.to_string())
                .or_else(|| best.result.as_ref().and_then(|r| r.fail_summary()))
                .unwrap_or_else(|| "провал без деталей".into());
            let fail_stage = best
                .result
                .as_ref()
                .and_then(|r| r.first_fail())
                .map(|v| v.stage)
                .unwrap_or(Stage::Syntax);

            // Дрифт и Tabu по типу провала.
            let drift_delta = match fail_stage {
                Stage::Boundary => 0.3,
                Stage::Syntax => 0.15,
                _ => 0.0,
            };
            if matches!(fail_stage, Stage::Boundary | Stage::Syntax) {
                self.tabu.forbid(&best.patch_bytes);
            }
            let loss = best.loss();
            self.last_error = Some(fail_summary.clone());
            self.history.push(HistoryItem {
                attempt: attempts,
                stage: fail_stage.as_str().into(),
                summary: short(&fail_summary, 300),
            });

            let directive = self.reg.on_step(&self.regulator_cfg, loss, drift_delta);
            let snapshot = self.snapshot(loss);
            let dir_json = serde_json::json!({
                "directive": format!("{directive:?}"),
                "fail_stage": fail_stage.as_str(),
                "loss": loss,
            });
            let _ = self.emit(
                SintState::HomeoReset,
                vec![
                    Part::text("text/x-sint-fail", fail_summary.clone()),
                    Part::text(
                        "text/x-sint-homeo",
                        serde_json::to_string(&dir_json).unwrap_or_default(),
                    ),
                ],
                Some(snapshot),
            );
            if self.opts.progress {
                eprintln!(
                    "[sint] попытка {attempts}: FAIL на {}; регулятор: {:?}",
                    fail_stage.as_str(),
                    directive
                );
            }

            match directive {
                sint_homeo::Directive::Accept => unreachable!("loss > 0"),
                sint_homeo::Directive::Continue | sint_homeo::Directive::Tighten => {}
                sint_homeo::Directive::ResetContext { hint } => {
                    self.tabu.hint(hint.clone());
                    self.last_error = Some(format!(
                        "{hint}; последняя ошибка: {}",
                        short(&fail_summary, 200)
                    ));
                }
                sint_homeo::Directive::Branch { width } => {
                    self.pending_beam = width;
                }
                sint_homeo::Directive::Escalate { tier } => {
                    if self.tier + 1 < self.mutators.len() {
                        self.tier += 1;
                        let _ = self.emit(
                            SintState::Escalate,
                            vec![Part::text(
                                "text/x-sint-note",
                                format!("эскалация модели → уровень {tier}"),
                            )],
                            Some(self.snapshot(loss)),
                        );
                    } else {
                        let _ = self.emit(
                            SintState::Escalate,
                            vec![Part::text(
                                "text/x-sint-note",
                                "каскад моделей исчерпан; продолжаем на текущем уровне",
                            )],
                            Some(self.snapshot(loss)),
                        );
                    }
                }
                sint_homeo::Directive::Abort { reason } => {
                    break RunVerdict::Rejected(reason);
                }
            }
        };

        let chain_ok = self.vault.verify_chain().is_ok();
        if !matches!(verdict, RunVerdict::Accepted) {
            let reason = verdict.to_string();
            let _ = self.emit(
                SintState::Rejected,
                vec![Part::text("text/x-sint-note", reason)],
                Some(self.snapshot(1.0)),
            );
        }

        if let (RunVerdict::Accepted, Some(out_dir)) = (&verdict, &self.opts.out_dir) {
            let _ = write_files(out_dir, &self.files);
        }

        RunSummary {
            run_id: self.vault.run_id.clone(),
            contract_id: self.contract.id.clone(),
            verdict,
            attempts,
            tokens: self.tokens_total,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            artifact_path: if self.files.is_empty() {
                None
            } else {
                Some(self.contract.artifact.path.clone())
            },
            chain_ok,
            log,
        }
    }

    /// Прогнать Sieve для материализованного кандидата.
    fn sieve_candidate(
        &self,
        contract: &Contract,
        brev_raw: Option<&str>,
        patch_bytes: &[u8],
        files: &[ArtifactFile],
    ) -> SieveResult {
        let workdir = tempfile::tempdir().expect("сэндбокс-каталог");
        let _ = write_files(workdir.path(), &contract_inputs(contract));
        let _ = write_files(workdir.path(), files);
        let env = OracleEnv {
            invariants: &contract.invariants,
            specs: &contract.oracles,
            tabu: &self.tabu,
            workdir: workdir.path(),
        };
        let cand = Candidate {
            brev_raw,
            patch_bytes,
            nodes: &[],
            files,
        };
        Sieve::run(&cand, &env)
    }

    /// Записать вердикты кандидата в ваулт и журнал.
    fn record_candidate(
        &mut self,
        contract: &Contract,
        attempt: u32,
        candidate: u32,
        _ev: &CandEval,
        result: &SieveResult,
        log: &mut Vec<OracleLogEntry>,
    ) {
        for v in &result.verdicts {
            log.push(OracleLogEntry {
                attempt,
                candidate,
                stage: v.stage.as_str().into(),
                pass: v.pass,
                summary: short(&v.summary, 160),
            });
        }
        let json = sint_oracles::verdicts_json(&result.verdicts);
        self.step += 1;
        let last_id = self.vault.last().map(|m| m.message_id.clone());
        let mut msg = SintMessage::new(
            contract.id.clone(),
            SintState::OracleCheck,
            last_id,
            vec![Part::text("text/x-sint-verdicts", json)],
        );
        msg.metrics = Some(self.snapshot(result.loss()));
        let _ = self.vault.append(&mut msg);
        self.bus.publish(format!(
            "{{\"event\":\"oracle\",\"attempt\":{attempt},\"candidate\":{candidate},\"pass\":{}}}",
            !result.failed
        ));
    }

    /// Фаза Refiner: улучшение принятого артефакта при сохранении корректности.
    fn refine(
        &mut self,
        contract: &Contract,
        refiner: &mut Box<dyn Worker>,
        _base_result: &SieveResult,
        log: &mut Vec<OracleLogEntry>,
        attempt: u32,
    ) {
        let contract_c = contract.clone();
        let hist = self.history.clone();
        let slice_text = build_slice(
            &contract_c,
            self.artifact_content(),
            None,
            &self.tabu,
            self.opts.max_ctx_bytes,
        )
        .render();
        let req = GenRequest {
            role: Role::Refiner,
            contract: &contract_c,
            context: &slice_text,
            attempt,
            history: &hist,
            beam: 1,
        };
        let t0 = refiner.tokens();
        let out = refiner.act(&req);
        self.tokens_total += refiner.tokens().saturating_sub(t0);
        let Ok(ActorOutput::Nodes(nodes)) = out else {
            return; // Refiner предложил заметку — пропускаем
        };
        let Ok(refined) = apply_nodes(&self.files, &nodes) else {
            return;
        };
        let r = self.sieve_candidate(
            &contract_c,
            None,
            &sint_brev::patch::print_nodes(&nodes).into_bytes(),
            &refined,
        );
        for v in &r.verdicts {
            log.push(OracleLogEntry {
                attempt,
                candidate: 99,
                stage: format!("REFINE:{}", v.stage.as_str()),
                pass: v.pass,
                summary: short(&v.summary, 160),
            });
        }
        if !r.failed && total_bytes(&refined) < total_bytes(&self.files) {
            let _ = self.emit(
                SintState::OracleCheck,
                vec![Part::text(
                    "text/x-sint-note",
                    format!(
                        "refiner: {} → {} байт, оракулы пройдены",
                        total_bytes(&self.files),
                        total_bytes(&refined)
                    ),
                )],
                Some(self.snapshot(0.0)),
            );
            self.files = refined;
        }
    }

    fn emit_accepted(&mut self, contract: &Contract, r: &SieveResult) {
        let mut parts = vec![Part::text(
            "text/x-sint-verdicts",
            sint_oracles::verdicts_json(&r.verdicts),
        )];
        if let Some(f) = self.files.iter().find(|f| f.path == contract.artifact.path) {
            parts.push(Part {
                content_type: "text/x-sint-artifact".into(),
                body: Body::Text(f.content.clone()),
            });
        }
        let snapshot = self.snapshot(0.0);
        let _ = self.emit(SintState::Accepted, parts, Some(snapshot));
    }

    /// Доступ к текущему артефакт-сету (для тестов и CLI).
    pub fn files(&self) -> &[ArtifactFile] {
        &self.files
    }
}

// ---------- вспомогательные функции ----------

fn contract_inputs(contract: &Contract) -> Vec<ArtifactFile> {
    contract
        .inputs
        .iter()
        .map(|(p, c)| ArtifactFile {
            path: p.clone(),
            content: c.clone(),
        })
        .collect()
}

fn apply_nodes(files: &[ArtifactFile], nodes: &[Node]) -> Result<Vec<ArtifactFile>, PatchError> {
    let mut out: Vec<ArtifactFile> = files.to_vec();
    for n in nodes {
        match n {
            Node::NewFile { path, content } => {
                if let Some(f) = out.iter_mut().find(|f| f.path == *path) {
                    f.content = content.clone();
                } else {
                    out.push(ArtifactFile {
                        path: path.clone(),
                        content: content.clone(),
                    });
                }
            }
            Node::Patch(plan) => {
                let f = out
                    .iter_mut()
                    .find(|f| f.path == plan.target)
                    .ok_or_else(|| {
                        PatchError::new(
                            PatchErrorKind::NotFound,
                            format!("целевой файл не найден: {}", plan.target),
                        )
                    })?;
                f.content = sint_brev::apply_ops(&f.content, &plan.ops)?;
            }
        }
    }
    Ok(out)
}

fn write_files(base: &std::path::Path, files: &[ArtifactFile]) -> std::io::Result<()> {
    for f in files {
        let p = base.join(&f.path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, &f.content)?;
    }
    Ok(())
}

fn total_bytes(files: &[ArtifactFile]) -> usize {
    files.iter().map(|f| f.content.len()).sum()
}

fn short(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    if n <= max_chars {
        s.to_string()
    } else {
        let t: String = s.chars().take(max_chars).collect();
        format!("{t}…")
    }
}

fn new_run_id(contract_id: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(format!("{contract_id}:{nanos}").as_bytes());
    let hex = h.finalize().to_hex().to_string();
    format!("r-{}", &hex[..8])
}

/// Демо-контракт примера (для CLI `sint demo`).
pub const DEMO_CONTRACT_BREV: &str = include_str!("../../../examples/contracts/demo-primes.brev");

/// Дым-прогон командного оракула в песочнице (используется тестами и CLI-самопроверкой).
pub fn probe_command(
    argv: &[String],
    cwd: &std::path::Path,
    timeout_s: u64,
) -> (i32, String, bool) {
    run_argv(argv, cwd, timeout_s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sint_actors::ScriptedMutator;

    fn demo_contract() -> Contract {
        sint_contracts::parse(DEMO_CONTRACT_BREV).expect("демо-контракт валиден")
    }

    fn py_ok() -> bool {
        let (code, _, _) = run_argv(
            &[
                "python3".into(),
                "-m".into(),
                "pytest".into(),
                "--version".into(),
            ],
            &std::env::temp_dir(),
            30,
        );
        code == 0
    }

    #[test]
    fn demo_reaches_accepted_through_boundary_tabu_tests() {
        if !py_ok() {
            eprintln!("python3/pytest недоступны — тест пропущен");
            return;
        }
        let base = std::env::temp_dir().join(format!("sint-eng-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let contract = demo_contract();
        let mut eng = Engine::new(
            contract,
            Workers {
                mutators: vec![Box::new(ScriptedMutator::new())],
                adversary: None,
                refiner: None,
            },
            &base,
            RunOptions {
                progress: false,
                ..Default::default()
            },
        )
        .unwrap();
        let rx = eng.bus.subscribe();
        let summary = eng.run();

        assert!(
            matches!(summary.verdict, RunVerdict::Accepted),
            "{summary:?}"
        );
        assert!(summary.chain_ok, "BLAKE3-цепочка валидна");
        // Путь из ТЗ: BOUNDARY (eval) → TABU (повтор) → TESTS (pytest) → PASS.
        let stages: Vec<&str> = summary
            .log
            .iter()
            .filter(|e| !e.pass)
            .map(|e| e.stage.as_str())
            .collect();
        assert!(stages.contains(&"BOUNDARY"), "stages={stages:?}");
        assert!(stages.contains(&"TABU"), "stages={stages:?}");
        assert!(stages.contains(&"TESTS"), "stages={stages:?}");
        // Tabu отработал мгновенно: у TABU-провала нет cost_ms у оракула pytest.
        // Артефакт корректен и в границах контракта.
        let files = eng.files();
        let art = files.iter().find(|f| f.path == "solve.py").unwrap();
        assert!(art.content.contains("def solve"));
        assert!(!art.content.contains("eval("));
        // Сообщения ваулта: SPEC → DRAFT×N → ORACLE_CHECK×N → HOMEO_RESET×K → ACCEPTED.
        assert!(eng.vault.by_state(SintState::Spec).len() == 1);
        assert!(!eng.vault.by_state(SintState::Accepted).is_empty());
        // Шина событий публикует шаги.
        assert!(rx.try_recv().is_ok(), "bus события идут");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn budget_exhaustion_is_reported() {
        let src = DEMO_CONTRACT_BREV.replace("(max-steps 12)", "(max-steps 2)");
        let contract = sint_contracts::parse(&src).unwrap();
        let base = std::env::temp_dir().join(format!("sint-eng-b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let mut eng = Engine::new(
            contract,
            Workers {
                mutators: vec![Box::new(ScriptedMutator::new())],
                adversary: None,
                refiner: None,
            },
            &base,
            RunOptions::default(),
        )
        .unwrap();
        let summary = eng.run();
        assert!(matches!(summary.verdict, RunVerdict::BudgetExhausted(_)));
        assert!(summary.chain_ok);
        assert!(!eng.vault.by_state(SintState::Rejected).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    struct TestRefiner;
    impl Worker for TestRefiner {
        fn name(&self) -> &str {
            "test-refiner"
        }
        fn tier(&self) -> u32 {
            1
        }
        fn act(&mut self, _req: &GenRequest) -> Result<ActorOutput, ActorError> {
            let src = "(patch (target \"solve.py\") (replace (find \"    solve(1) == []; порядок множителей — по возрастанию простого.\\n\") (with \"\")))";
            let items = sint_brev::parse(src).unwrap();
            let nodes = sint_brev::patch::parse_nodes(&items).unwrap();
            Ok(ActorOutput::Nodes(nodes))
        }
        fn tokens(&self) -> u64 {
            10
        }
    }

    #[test]
    fn refiner_improves_and_keeps_correctness() {
        if !py_ok() {
            eprintln!("python3/pytest недоступны — тест пропущен");
            return;
        }
        let base = std::env::temp_dir().join(format!("sint-eng-r-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let contract = demo_contract();
        let mut eng = Engine::new(
            contract,
            Workers {
                mutators: vec![Box::new(ScriptedMutator::new())],
                adversary: None,
                refiner: Some(Box::new(TestRefiner)),
            },
            &base,
            RunOptions {
                with_refiner: true,
                ..Default::default()
            },
        )
        .unwrap();
        let summary = eng.run();
        assert!(matches!(summary.verdict, RunVerdict::Accepted));
        let art = eng.files().iter().find(|f| f.path == "solve.py").unwrap();
        assert!(
            !art.content.contains("порядок множителей — по возрастанию"),
            "рефайнер должен был сжать докстринг"
        );
        assert!(art.content.contains("def solve"), "корректность сохранена");
        assert!(summary.log.iter().any(|e| e.stage.starts_with("REFINE:")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
