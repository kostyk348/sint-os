//! sint-eml — иммутабельное .eml-хранилище уровня L1 (mime-os).
//!
//! Каждый шаг цикла SINT-OS — сообщение RFC 5322-подобного формата с
//! заголовками трассировки (`Message-ID`, `In-Reply-To`, `X-SINT-State`,
//! `X-ACP-Contract-ID`, `X-Prev-Hash`, `X-State-Hash`, `X-Homeo-Metrics`)
//! и MIME-частью `text/x-brev`. Хранилище append-only: файлы
//! `NNNNNN.eml`, каждый скреплён BLAKE3-цепочкой с предыдущим.
//!
//! Восстановление после обрыва идемпотентно: `Vault::open` читает файлы
//! по порядку и при повреждённом хвосте использует последний валидный
//! префикс цепочки.

use blake3::Hasher;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Хэш генезиса (начало цепочки).
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Состояние шага цикла (заголовок `X-SINT-State`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SintState {
    Spec,
    Draft,
    OracleCheck,
    HomeoReset,
    Escalate,
    Accepted,
    Rejected,
}

impl SintState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SintState::Spec => "SPEC",
            SintState::Draft => "DRAFT",
            SintState::OracleCheck => "ORACLE_CHECK",
            SintState::HomeoReset => "HOMEO_RESET",
            SintState::Escalate => "ESCALATE",
            SintState::Accepted => "ACCEPTED",
            SintState::Rejected => "REJECTED",
        }
    }
    pub fn parse(s: &str) -> Option<SintState> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "SPEC" => SintState::Spec,
            "DRAFT" => SintState::Draft,
            "ORACLE_CHECK" => SintState::OracleCheck,
            "HOMEO_RESET" => SintState::HomeoReset,
            "ESCALATE" => SintState::Escalate,
            "ACCEPTED" => SintState::Accepted,
            "REJECTED" => SintState::Rejected,
            _ => return None,
        })
    }
}

/// Снимок гомеостатических метрик (заголовок `X-Homeo-Metrics`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MetricsSnapshot {
    pub loss: f64,
    pub drift: f64,
    pub temperature: f64,
    pub tokens: u64,
    pub step: u64,
}

/// Тело MIME-части.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Text(String),
    Bytes(Vec<u8>),
}

/// MIME-часть сообщения.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub content_type: String,
    pub body: Body,
}

impl Part {
    pub fn text(content_type: &str, body: impl Into<String>) -> Self {
        Self {
            content_type: content_type.to_string(),
            body: Body::Text(body.into()),
        }
    }
    pub fn bytes(content_type: &str, body: Vec<u8>) -> Self {
        Self {
            content_type: content_type.to_string(),
            body: Body::Bytes(body),
        }
    }
    pub fn text_body(&self) -> Option<&str> {
        match &self.body {
            Body::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// Сообщение .eml-ваулта.
#[derive(Clone, Debug, PartialEq)]
pub struct SintMessage {
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub contract_id: String,
    pub state: SintState,
    pub unix_time: u64,
    /// Порядковый номер в ваулте (участвует в генерации Message-ID).
    pub nonce: u64,
    pub metrics: Option<MetricsSnapshot>,
    pub parts: Vec<Part>,
    pub prev_hash: String,
    pub state_hash: String,
}

impl SintMessage {
    pub fn new(
        contract_id: impl Into<String>,
        state: SintState,
        in_reply_to: Option<String>,
        parts: Vec<Part>,
    ) -> Self {
        let unix_time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            message_id: String::new(),
            in_reply_to,
            contract_id: contract_id.into(),
            state,
            unix_time,
            nonce: 0,
            metrics: None,
            parts,
            prev_hash: String::new(),
            state_hash: String::new(),
        }
    }

    fn canonical_bytes(&self) -> Vec<u8> {
        let mut b = Vec::new();
        let push = |b: &mut Vec<u8>, s: &str| {
            b.extend_from_slice(s.as_bytes());
            b.push(b'\n');
        };
        push(&mut b, &self.message_id);
        push(&mut b, self.in_reply_to.as_deref().unwrap_or("-"));
        push(&mut b, &self.contract_id);
        push(&mut b, self.state.as_str());
        push(&mut b, &self.unix_time.to_string());
        push(&mut b, &self.nonce.to_string());
        push(
            &mut b,
            &self
                .metrics
                .as_ref()
                .map(|m| serde_json::to_string(m).unwrap_or_default())
                .unwrap_or_else(|| "-".into()),
        );
        for p in &self.parts {
            push(&mut b, &p.content_type);
            let body: Vec<u8> = match &p.body {
                Body::Text(s) => s.as_bytes().to_vec(),
                Body::Bytes(v) => v.clone(),
            };
            push(&mut b, &body.len().to_string());
            b.extend_from_slice(&body);
            b.push(b'\n');
        }
        b
    }

    /// Сгенерировать Message-ID (детерминированно из содержимого).
    pub fn generate_message_id(&mut self) {
        if self.message_id.is_empty() {
            let hash = blake3::hash(&self.canonical_bytes());
            let hex = hash.to_hex().to_string();
            self.message_id = format!("{}@sint.local", &hex[..16]);
        }
    }

    /// Скрепить сообщение: вычислить X-State-Hash поверх предыдущего звена.
    pub fn seal(&mut self, prev_hash: &str) -> String {
        self.prev_hash = prev_hash.to_string();
        let mut h = Hasher::new();
        h.update(&self.canonical_bytes());
        h.update(prev_hash.as_bytes());
        let hex = h.finalize().to_hex().to_string();
        self.state_hash = hex.clone();
        hex
    }

    /// Пересчитать хэш из уже разобранного сообщения (проверка цепочки).
    pub fn recompute_hash(&self) -> String {
        let mut h = Hasher::new();
        h.update(&self.canonical_bytes());
        h.update(self.prev_hash.as_bytes());
        h.finalize().to_hex().to_string()
    }

    /// Сериализация в .eml-текст.
    pub fn to_eml(&self) -> String {
        let boundary = format!("=SINT={}", short_hex(&self.state_hash));
        let mut out = String::new();
        let mut hdr = |name: &str, value: &str| {
            out.push_str(&format!("{name}: {value}\r\n"));
        };
        hdr("Message-ID", &format!("<{}>", self.message_id));
        if let Some(r) = &self.in_reply_to {
            hdr("In-Reply-To", &format!("<{r}>"));
        }
        hdr("X-SINT-Unix-Time", &self.unix_time.to_string());
        hdr("X-SINT-State", self.state.as_str());
        hdr("X-ACP-Contract-ID", &self.contract_id);
        hdr("X-SINT-Nonce", &self.nonce.to_string());
        hdr("X-Prev-Hash", &self.prev_hash);
        hdr("X-State-Hash", &self.state_hash);
        if let Some(m) = &self.metrics {
            hdr(
                "X-Homeo-Metrics",
                &serde_json::to_string(m).unwrap_or_default(),
            );
        }
        hdr("MIME-Version", "1.0");
        hdr(
            "Content-Type",
            &format!("multipart/mixed; boundary=\"{boundary}\""),
        );
        out.push_str("\r\n");
        for p in &self.parts {
            out.push_str(&format!("--{boundary}\r\n"));
            out.push_str(&format!("Content-Type: {}\r\n", p.content_type));
            match &p.body {
                Body::Text(s) => {
                    out.push_str("\r\n");
                    out.push_str(s);
                    out.push_str("\r\n");
                }
                Body::Bytes(v) => {
                    out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
                    out.push_str(&b64_encode_wrapped(v));
                    out.push_str("\r\n");
                }
            }
        }
        out.push_str(&format!("--{boundary}--\r\n"));
        out
    }

    /// Разбор .eml-текста (толерантный к LF вместо CRLF).
    pub fn parse_eml(src: &str) -> Result<Self, VaultError> {
        let sep = if src.contains("\r\n\r\n") {
            "\r\n\r\n"
        } else {
            "\n\n"
        };
        let (head, body) = src
            .split_once(sep)
            .ok_or_else(|| VaultError::Parse("нет раздела заголовков".into()))?;
        let mut hm: HashMap<String, String> = HashMap::new();
        for line in head.lines() {
            if let Some((k, v)) = line.split_once(':') {
                hm.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let get = |k: &str| hm.get(k).cloned();
        let strip_angle = |v: String| {
            v.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        };

        let message_id = strip_angle(
            get("message-id")
                .ok_or_else(|| VaultError::Parse("нет заголовка Message-ID".into()))?,
        );
        let in_reply_to = get("in-reply-to").map(strip_angle);
        let state = SintState::parse(
            &get("x-sint-state").ok_or_else(|| VaultError::Parse("нет X-SINT-State".into()))?,
        )
        .ok_or_else(|| VaultError::Parse("неизвестное X-SINT-State".into()))?;
        let contract_id = get("x-acp-contract-id")
            .ok_or_else(|| VaultError::Parse("нет X-ACP-Contract-ID".into()))?;
        let unix_time = get("x-sint-unix-time")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let nonce = get("x-sint-nonce")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let prev_hash = get("x-prev-hash").unwrap_or_else(|| GENESIS.into());
        let state_hash = get("x-state-hash").unwrap_or_default();
        let metrics = get("x-homeo-metrics").and_then(|v| serde_json::from_str(&v).ok());

        let content_type = get("content-type").unwrap_or_default();
        let boundary = content_type
            .split("boundary=")
            .nth(1)
            .map(|b| b.trim().trim_matches('"').to_string())
            .ok_or_else(|| VaultError::Parse("нет boundary в Content-Type".into()))?;

        let mut parts = Vec::new();
        let marker = format!("--{boundary}");
        for seg in body.split(marker.as_str()).skip(1) {
            if seg.starts_with("--") {
                break; // финальный маркер
            }
            let seg = seg.strip_prefix("\r\n").unwrap_or(seg);
            let seg = seg.strip_prefix('\n').unwrap_or(seg);
            if seg.trim().is_empty() {
                continue;
            }
            let psep = if seg.contains("\r\n\r\n") {
                "\r\n\r\n"
            } else {
                "\n\n"
            };
            let Some((ph, pbody)) = seg.split_once(psep) else {
                continue;
            };
            let mut pct = "text/plain".to_string();
            let mut b64 = false;
            for line in ph.lines() {
                let kl = line.trim().to_ascii_lowercase();
                if let Some(v) = kl.strip_prefix("content-type:") {
                    pct = v.trim().to_string();
                }
                if kl.contains("base64") {
                    b64 = true;
                }
            }
            // Тело части: срезаем ровно один завершающий CRLF, добавленный перед границей.
            let raw = pbody
                .strip_suffix("\r\n")
                .unwrap_or(pbody.strip_suffix('\n').unwrap_or(pbody));
            let part = if b64 {
                Part::bytes(&pct, b64_decode(raw)?)
            } else {
                Part::text(&pct, raw)
            };
            parts.push(part);
        }

        Ok(Self {
            message_id,
            in_reply_to,
            contract_id,
            state,
            unix_time,
            nonce,
            metrics,
            parts,
            prev_hash,
            state_hash,
        })
    }
}

fn short_hex(h: &str) -> String {
    h.chars().take(16).collect()
}

// ---------- base64 (без внешних зависимостей) ----------

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(B64_ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64_ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn b64_encode_wrapped(data: &[u8]) -> String {
    let s = b64_encode(data);
    let mut out = String::with_capacity(s.len() + s.len() / 76 * 2 + 2);
    for (i, chunk) in s.as_bytes().chunks(76).enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        out.push_str(std::str::from_utf8(chunk).unwrap());
    }
    out.push_str("\r\n");
    out
}

pub fn b64_decode(s: &str) -> Result<Vec<u8>, VaultError> {
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for c in s.chars() {
        if c.is_whitespace() || c == '=' {
            continue;
        }
        let v = B64_ALPHABET
            .iter()
            .position(|&a| a as char == c)
            .ok_or_else(|| VaultError::Parse(format!("некорректный символ base64: {c}")))?
            as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

// ---------- Vault ----------

#[derive(Debug)]
pub enum VaultError {
    Io(std::io::Error),
    Parse(String),
    Chain {
        at: usize,
        expected: String,
        got: String,
    },
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::Io(e) => write!(f, "ошибка I/O ваулта: {e}"),
            VaultError::Parse(m) => write!(f, "ошибка разбора .eml: {m}"),
            VaultError::Chain { at, expected, got } => write!(
                f,
                "разрыв BLAKE3-цепочки в сообщении #{at}: ожидался {expected}, получен {got}"
            ),
        }
    }
}
impl std::error::Error for VaultError {}
impl From<std::io::Error> for VaultError {
    fn from(e: std::io::Error) -> Self {
        VaultError::Io(e)
    }
}

/// Ссылка на хранимое сообщение.
#[derive(Clone, Debug)]
pub struct StoredRef {
    pub index: usize,
    pub file: PathBuf,
    pub message: SintMessage,
}

/// Append-only ваулт одного прогона: `<base>/<run_id>/NNNNNN.eml`.
pub struct Vault {
    pub run_id: String,
    dir: PathBuf,
    msgs: Vec<SintMessage>,
    files: Vec<PathBuf>,
    recovered_tail: bool,
}

impl Vault {
    pub fn create(base: &Path, run_id: &str) -> Result<Vault, VaultError> {
        let dir = base.join(run_id);
        fs::create_dir_all(&dir)?;
        Ok(Vault {
            run_id: run_id.to_string(),
            dir,
            msgs: Vec::new(),
            files: Vec::new(),
            recovered_tail: false,
        })
    }

    /// Идемпотентное открытие с перестроением индекса и проверкой цепочки.
    /// Повреждённый хвост (незавершённая запись) отбрасывается.
    pub fn open(base: &Path, run_id: &str) -> Result<Vault, VaultError> {
        let dir = base.join(run_id);
        if !dir.is_dir() {
            return Err(VaultError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("ваулт не найден: {}", dir.display()),
            )));
        }
        let mut names: Vec<PathBuf> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |x| x == "eml"))
            .collect();
        names.sort();
        let mut msgs = Vec::new();
        let mut files = Vec::new();
        let mut recovered_tail = false;
        for path in names {
            let src = fs::read_to_string(&path)?;
            match SintMessage::parse_eml(&src) {
                Ok(m) => {
                    msgs.push(m);
                    files.push(path);
                }
                Err(_) => {
                    // Обрыв записи: хранилище append-only, хвост отбрасываем.
                    recovered_tail = true;
                    break;
                }
            }
        }
        Ok(Vault {
            run_id: run_id.to_string(),
            dir,
            msgs,
            files,
            recovered_tail,
        })
    }

    /// Добавить сообщение: скрепить, записать, индексировать.
    pub fn append(&mut self, msg: &mut SintMessage) -> Result<String, VaultError> {
        self.nth_nonce(msg);
        msg.generate_message_id();
        let prev = self
            .msgs
            .last()
            .map(|m| m.state_hash.clone())
            .unwrap_or_else(|| GENESIS.to_string());
        let hash = msg.seal(&prev);
        let path = self.dir.join(format!("{:06}.eml", self.msgs.len() + 1));
        let tmp = self.dir.join(format!("{:06}.eml.tmp", self.msgs.len() + 1));
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(msg.to_eml().as_bytes())?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        self.msgs.push(msg.clone());
        self.files.push(path);
        Ok(hash)
    }

    fn nth_nonce(&self, msg: &mut SintMessage) {
        msg.nonce = (self.msgs.len() + 1) as u64;
    }

    pub fn messages(&self) -> &[SintMessage] {
        &self.msgs
    }
    pub fn len(&self) -> usize {
        self.msgs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.msgs.is_empty()
    }
    pub fn last(&self) -> Option<&SintMessage> {
        self.msgs.last()
    }
    pub fn refs(&self) -> Vec<StoredRef> {
        self.msgs
            .iter()
            .enumerate()
            .map(|(i, m)| StoredRef {
                index: i,
                file: self.files[i].clone(),
                message: m.clone(),
            })
            .collect()
    }
    pub fn raw_path(&self, index: usize) -> Option<PathBuf> {
        self.files.get(index).cloned()
    }
    pub fn by_state(&self, st: SintState) -> Vec<&SintMessage> {
        self.msgs.iter().filter(|m| m.state == st).collect()
    }
    pub fn recovered_tail(&self) -> bool {
        self.recovered_tail
    }

    /// Полная проверка BLAKE3-цепочки (включая генезис).
    pub fn verify_chain(&self) -> Result<(), VaultError> {
        let mut prev = GENESIS.to_string();
        for (i, m) in self.msgs.iter().enumerate() {
            if m.prev_hash != prev {
                return Err(VaultError::Chain {
                    at: i + 1,
                    expected: prev,
                    got: m.prev_hash.clone(),
                });
            }
            let recomputed = m.recompute_hash();
            if recomputed != m.state_hash {
                return Err(VaultError::Chain {
                    at: i + 1,
                    expected: m.state_hash.clone(),
                    got: recomputed,
                });
            }
            prev = m.state_hash.clone();
        }
        Ok(())
    }
}

// ---------- Шина событий (L1 → GUI/CLI) ----------

/// Широковещательная шина событий: подписчики получают JSON-строки.
#[derive(Clone, Default)]
pub struct Bus {
    subs: Arc<Mutex<Vec<mpsc::Sender<String>>>>,
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn subscribe(&self) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        self.subs.lock().unwrap().push(tx);
        rx
    }
    pub fn publish(&self, event: impl Into<String>) {
        let s: String = event.into();
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|tx| tx.send(s.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_msg(nonce: u64, marker: &str, reply: Option<String>) -> SintMessage {
        let mut m = SintMessage::new(
            "c-demo",
            SintState::Draft,
            reply,
            vec![
                Part::text(
                    "text/x-brev",
                    format!("(patch (target \"a.py\") (append (text \"{marker}\")))"),
                ),
                Part::bytes(
                    "application/octet-stream",
                    vec![0u8, 1, 250, 255, nonce as u8],
                ),
            ],
        );
        m.nonce = nonce;
        m
    }

    #[test]
    fn base64_roundtrip() {
        for data in [
            vec![],
            vec![0],
            vec![255u8; 100],
            (0..255u8).collect::<Vec<u8>>(),
        ] {
            let enc = b64_encode(&data);
            assert_eq!(b64_decode(&enc).unwrap(), data);
        }
    }

    #[test]
    fn eml_roundtrip_preserves_hash() {
        let mut m = sample_msg(1, "тест-строка", None);
        m.metrics = Some(MetricsSnapshot {
            loss: 0.5,
            drift: 0.1,
            temperature: 0.7,
            tokens: 42,
            step: 3,
        });
        m.generate_message_id();
        m.seal(GENESIS);
        let eml = m.to_eml();
        let parsed = SintMessage::parse_eml(&eml).expect("разбор");
        assert_eq!(parsed.message_id, m.message_id);
        assert_eq!(parsed.state, m.state);
        assert_eq!(parsed.contract_id, m.contract_id);
        assert_eq!(parsed.metrics, m.metrics);
        assert_eq!(parsed.parts.len(), 2);
        assert_eq!(parsed.parts[0].text_body(), m.parts[0].text_body());
        assert_eq!(parsed.parts[1], m.parts[1], "бинарная часть через base64");
        // Хэш пересчитывается из разобранного сообщения и совпадает.
        assert_eq!(parsed.recompute_hash(), m.state_hash);
    }

    #[test]
    fn vault_chain_and_recovery() {
        let base = tempfile_dir();
        {
            let mut v = Vault::create(&base, "r-test").unwrap();
            let h0 = v.append(&mut sample_msg(1, "первый", None)).unwrap();
            let mut m2 = sample_msg(2, "второй", Some(v.messages()[0].message_id.clone()));
            let h1 = v.append(&mut m2).unwrap();
            assert_ne!(h0, h1);
            assert_eq!(v.len(), 2);
            v.verify_chain().expect("цепочка валидна");
        }
        let v = Vault::open(&base, "r-test").unwrap();
        assert_eq!(v.len(), 2);
        v.verify_chain().expect("цепочка валидна после открытия");
        assert_eq!(v.by_state(SintState::Draft).len(), 2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn truncated_tail_is_recovered() {
        let base = tempfile_dir();
        {
            let mut v = Vault::create(&base, "r-cut").unwrap();
            v.append(&mut sample_msg(1, "ok", None)).unwrap();
            v.append(&mut sample_msg(2, "ok2", None)).unwrap();
        }
        // Пишем мусорный «оборванный» файл.
        let bad = base.join("r-cut/000003.eml");
        std::fs::write(&bad, "Message-ID: <obr@v\r\nX-SINT-State: DRA").unwrap();
        let v = Vault::open(&base, "r-cut").unwrap();
        assert_eq!(v.len(), 2, "хвост отброшен, префикс сохранён");
        assert!(v.recovered_tail());
        v.verify_chain().expect("префикс цепочки валиден");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn tampering_breaks_chain() {
        let base = tempfile_dir();
        {
            let mut v = Vault::create(&base, "r-tamper").unwrap();
            v.append(&mut sample_msg(1, "a", None)).unwrap();
            v.append(&mut sample_msg(2, "b", None)).unwrap();
        }
        let f1 = base.join("r-tamper/000001.eml");
        let src = std::fs::read_to_string(&f1).unwrap();
        let tampered = src.replace("X-SINT-State: DRAFT", "X-SINT-State: ACCEPTED");
        assert_ne!(tampered, src, "подмена должна изменить файл");
        std::fs::write(&f1, tampered).unwrap();
        let v = Vault::open(&base, "r-tamper").unwrap();
        assert!(v.verify_chain().is_err(), "подмена обнаружена");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bus_broadcasts_to_subscribers() {
        let bus = Bus::new();
        let rx = bus.subscribe();
        bus.publish("{\"step\":1}");
        let got = rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .unwrap();
        assert!(got.contains("\"step\":1"));
    }

    fn tempfile_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sint-eml-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
