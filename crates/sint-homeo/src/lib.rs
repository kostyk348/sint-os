//! sint-homeo — гомеостатический регулятор Homeo (уровень L3 по ТЗ §4.3).
//!
//! Отслеживает:
//! * функцию потерь `L_t` (доля проваленных ступеней оракула на шаге),
//! * семантический дрифт `D_t` (выход за границы контракта, ослабление проверок),
//! * температуру `T_t` (доля стохастичности воркеров).
//!
//! Реакции (`Directive`): продолжить / сузить правки / сбросить отравленный
//! контекст (+Tabu-подсказка) / ветвление (beam) / эскалация модели / принять /
//! прервать. Все решения детерминированы относительно потока наблюдений.

use blake3::Hasher;
use std::collections::HashSet;

/// Полный снимок метрик шага (пишется в `X-Homeo-Metrics`).
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Metrics {
    /// Функция потерь на последнем шаге [0..1].
    pub loss: f64,
    /// Накопленный дрифт [0..1].
    pub drift: f64,
    /// Температура [0..1].
    pub temperature: f64,
    /// Суммарный расход токенов.
    pub tokens: u64,
    /// Номер шага.
    pub step: u64,
    /// Счётчик стагнации (ΔL ≈ 0).
    pub stagnation: u32,
    /// Сколько раз сбрасывался контекст.
    pub resets: u32,
    /// Сколько раз эскалировалась модель.
    pub escalations: u32,
}

/// Tabu-список: BLAKE3-хэши запрещённых (повторённых/дрифтовых) патчей.
#[derive(Default)]
pub struct Tabu {
    hashes: HashSet<String>,
    pub hints: Vec<String>,
}

impl Tabu {
    pub fn new() -> Self {
        Self::default()
    }

    /// Запретить содержимое патча; вернуть его хэш.
    pub fn forbid(&mut self, bytes: &[u8]) -> String {
        let mut h = Hasher::new();
        h.update(bytes);
        let hex = h.finalize().to_hex().to_string();
        self.hashes.insert(hex.clone());
        hex
    }

    /// Запрещён ли этот патч.
    pub fn is_forbidden(&self, bytes: &[u8]) -> bool {
        let mut h = Hasher::new();
        h.update(bytes);
        self.hashes.contains(&h.finalize().to_hex().to_string())
    }

    pub fn len(&self) -> usize {
        self.hashes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    /// Добавить подсказку для среза контекста (без дублей).
    pub fn hint(&mut self, hint: impl Into<String>) {
        let h: String = hint.into();
        if !self.hints.contains(&h) {
            self.hints.push(h);
        }
    }
}

/// Директива регулятора на следующий шаг.
#[derive(Clone, Debug, PartialEq)]
pub enum Directive {
    /// Продолжить.
    Continue,
    /// Сходимость: снизить температуру, сузить правки.
    Tighten,
    /// Сброс отравленного контекста + подсказка.
    ResetContext { hint: String },
    /// Ветвление: следующие `width` кандидатов подряд, выбрать лучший.
    Branch { width: u32 },
    /// Эскалация модели на следующий уровень каскада.
    Escalate { tier: u32 },
    /// Кандидат принят (loss == 0).
    Accept,
    /// Прервать прогон.
    Abort { reason: String },
}

/// Конфигурация регулятора.
#[derive(Clone, Debug)]
pub struct Regulator {
    /// Порог сходимости: loss ниже него считается нулем.
    pub eps: f64,
    /// Сколько шагов ΔL≈0 подряд считаем стагнацией.
    pub window: usize,
    /// Порог дрифта, после которого сбрасываем контекст.
    pub drift_max: f64,
    /// Начальная температура.
    pub temp0: f64,
    /// Минимальная температура.
    pub temp_min: f64,
}

impl Default for Regulator {
    fn default() -> Self {
        Self {
            eps: 1e-3,
            window: 2,
            drift_max: 0.5,
            temp0: 0.7,
            temp_min: 0.2,
        }
    }
}

/// Состояние регулятора.
#[derive(Clone, Debug)]
pub struct RegulatorState {
    pub temperature: f64,
    pub drift: f64,
    pub stagnation: u32,
    pub resets: u32,
    pub escalations: u32,
    prev_loss: Option<f64>,
}

impl Regulator {
    pub fn new_state(&self) -> RegulatorState {
        RegulatorState {
            temperature: self.temp0,
            drift: 0.0,
            stagnation: 0,
            resets: 0,
            escalations: 0,
            prev_loss: None,
        }
    }
}

impl RegulatorState {
    /// Отработать один шаг цикла: наблюдения → директива.
    pub fn on_step(&mut self, cfg: &Regulator, loss: f64, drift_delta: f64) -> Directive {
        // Дрифт накапливается и затухает медленно.
        self.drift = (self.drift + drift_delta).min(1.0);

        if loss <= cfg.eps {
            // Сходимость: охлаждение и сужение правок.
            self.temperature = (self.temperature * 0.5).max(cfg.temp_min);
            self.stagnation = 0;
            return Directive::Accept;
        }

        if self.drift > cfg.drift_max {
            self.resets += 1;
            self.drift *= 0.5; // сброс снимает часть накопленного дрифта
            self.temperature = (self.temperature + 0.15).min(1.0);
            return Directive::ResetContext {
                hint: "дрифт: выход за границы контракта; вернуться в разрешённый срез".into(),
            };
        }

        let dl = self.prev_loss.map(|p| loss - p);
        self.prev_loss = Some(loss);

        match dl {
            // Реальный прогресс — охлаждаемся и продолжаем.
            Some(d) if d < -cfg.eps => {
                self.stagnation = 0;
                self.temperature = self.temperature.max(cfg.temp_min) * 0.9;
                Directive::Continue
            }
            // Нет прогресса — ступенчатая эскалация реакций.
            _ => {
                self.stagnation += 1;
                match self.stagnation {
                    1 => {
                        self.resets += 1;
                        Directive::ResetContext {
                            hint: "стагнация: ΔL≈0; сброс контекста и повтор с чистого среза"
                                .into(),
                        }
                    }
                    2 => {
                        self.temperature = (self.temperature + 0.15).min(1.0);
                        Directive::Branch { width: 2 }
                    }
                    3 => {
                        self.escalations += 1;
                        Directive::Escalate {
                            tier: self.escalations,
                        }
                    }
                    4 => {
                        self.resets += 1;
                        Directive::ResetContext {
                            hint: "повторная стагнация: сменить стратегию кандидата".into(),
                        }
                    }
                    5 => {
                        self.escalations += 1;
                        Directive::Escalate {
                            tier: self.escalations,
                        }
                    }
                    _ => Directive::Abort {
                        reason: "стагнация не устранена после сбросов и эскалаций".into(),
                    },
                }
            }
        }
    }

    /// Снимок метрик для журнала.
    pub fn snapshot(&self, loss: f64, tokens: u64, step: u64) -> Metrics {
        Metrics {
            loss,
            drift: self.drift,
            temperature: self.temperature,
            tokens,
            step,
            stagnation: self.stagnation,
            resets: self.resets,
            escalations: self.escalations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Regulator {
        Regulator::default()
    }

    #[test]
    fn converge_accepts_and_cools() {
        let c = cfg();
        let mut st = c.new_state();
        assert_eq!(st.on_step(&c, 0.0, 0.0), Directive::Accept);
        assert!(st.temperature < c.temp0, "охлаждение при сходимости");
    }

    #[test]
    fn progress_continues_and_cools() {
        let c = cfg();
        let mut st = c.new_state();
        st.on_step(&c, 1.0, 0.0); // фиксирует prev_loss=1.0, стагнация=1
        let d = st.on_step(&c, 0.6, 0.0); // ΔL<0 → прогресс
        assert_eq!(d, Directive::Continue);
        assert_eq!(st.stagnation, 0);
    }

    #[test]
    fn stagnation_ladder() {
        let c = cfg();
        let mut st = c.new_state();
        // Первый шаг: prev_loss=None → трактуется как «нет прогресса» → стагнация 1.
        assert!(matches!(
            st.on_step(&c, 1.0, 0.0),
            Directive::ResetContext { .. }
        ));
        assert!(matches!(
            st.on_step(&c, 1.0, 0.0),
            Directive::Branch { width: 2 }
        ));
        assert!(matches!(
            st.on_step(&c, 1.0, 0.0),
            Directive::Escalate { tier: 1 }
        ));
        assert!(matches!(
            st.on_step(&c, 1.0, 0.0),
            Directive::ResetContext { .. }
        ));
        assert!(matches!(
            st.on_step(&c, 1.0, 0.0),
            Directive::Escalate { tier: 2 }
        ));
        assert!(matches!(st.on_step(&c, 1.0, 0.0), Directive::Abort { .. }));
    }

    #[test]
    fn drift_triggers_reset() {
        let c = cfg();
        let mut st = c.new_state();
        let d = st.on_step(&c, 0.9, 0.6);
        assert!(matches!(d, Directive::ResetContext { .. }));
        assert!(st.drift < 0.6, "сброс снимает часть дрифта");
    }

    #[test]
    fn tabu_forbids_content_and_hints_dedup() {
        let mut t = Tabu::new();
        let hash = t.forbid(b"patch-v1");
        assert!(t.is_forbidden(b"patch-v1"));
        assert!(!t.is_forbidden(b"patch-v2"));
        t.hint("совет");
        t.hint("совет");
        assert_eq!(t.hints.len(), 1);
        assert!(!hash.is_empty());
    }

    #[test]
    fn snapshot_fields() {
        let c = cfg();
        let st = c.new_state();
        let m = st.snapshot(0.5, 123, 4);
        assert_eq!(m.loss, 0.5);
        assert_eq!(m.tokens, 123);
        assert_eq!(m.step, 4);
    }
}
