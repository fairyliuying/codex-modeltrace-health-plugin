//! 指纹库管理：内置库、`host.state` 分片热更新、`v6_portable` 兼容门禁与回滚。
//!
//! 指纹库快照随插件打包（`vendor/modeltrace/data/unified_bank.json`），
//! 来源提交记录在 `vendor/modeltrace/SOURCE.json`。用户手动触发下载更新时，
//! 后端先执行 `v6_portable` 解码与冒烟兼容门禁，通过后以 Base64 分片写入
//! `host.state`（`bank` 命名空间），再原子切换 `override-meta`；
//! 回滚时删除覆盖元数据与分片，恢复内置指纹库。

use crate::{fingerprint, host_calls};
use gateway_plugin_sdk::{
    call::host::{StateDeleteRequest, StatePutRequest},
    client::HostClient,
    PluginFault,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, OnceLock, RwLock};

const BANK_JSON: &str = include_str!("../../vendor/modeltrace/data/unified_bank.json");
const SOURCE_JSON: &str = include_str!("../../vendor/modeltrace/SOURCE.json");

pub(crate) const BANK_STATE_NAMESPACE: &str = "bank";
pub(crate) const BANK_CHECK_KEY: &str = "update-check";
const OVERRIDE_META_KEY: &str = "override-meta";

/// 单片原始字节上限：128 KiB -> Base64 约 175 KiB，严格低于 256 KiB 状态单值上限。
pub(crate) const SHARD_RAW_BYTES: usize = 128 * 1024;
/// 允许的最大热更新指纹库体积（10 MiB，分片后不超过 12 MiB 配额与 94 片记录上限）。
pub(crate) const MAX_BANK_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
const MAX_SHARD_COUNT: usize = 90;

/// 上游仓库与指纹库文件路径，检查更新与下载时使用。
pub(crate) const UPSTREAM_REPOSITORY: &str = "xqy2006/ModelTrace";
pub(crate) const UPSTREAM_BANK_PATH: &str = "data/unified_bank.json";

/// 内置指纹库原始 JSON（归因算法解码 v6_portable 张量时使用）。
pub(crate) fn bank_json() -> &'static str {
    BANK_JSON
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankInfo {
    pub schema: String,
    pub built_at: String,
    pub method_name: String,
    pub model_count: usize,
    pub models: Vec<BankModel>,
    pub source_repository: String,
    pub source_commit: String,
    pub active_source: String,
    pub embedded_commit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankModel {
    pub id: String,
    pub display_name: String,
    pub family: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankCheckState {
    pub source_commit: String,
    pub checked_at_ms: u64,
    pub latest_commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverrideMeta {
    generation: u64,
    source_repository: String,
    source_commit: String,
    downloaded_at_ms: u64,
    total_bytes: usize,
    sha256: String,
    shard_count: usize,
    shard_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverrideShard {
    index: usize,
    b64: String,
}

#[derive(Deserialize)]
struct RawBank {
    schema: String,
    built_at: String,
    method: RawMethod,
    models: Vec<RawModel>,
}

#[derive(Deserialize)]
struct RawMethod {
    name: String,
}

#[derive(Deserialize)]
struct RawModel {
    id: String,
    display_name: String,
    family: String,
}

#[derive(Deserialize)]
struct RawSource {
    repository: String,
    commit: String,
}

/// 进程内当前生效的指纹库（元信息 + 已解码张量）。
pub(crate) struct ActiveBank {
    pub info: BankInfo,
    loaded: Option<fingerprint::LoadedBank>,
}

impl ActiveBank {
    pub(crate) fn loaded(&self) -> &fingerprint::LoadedBank {
        self.loaded
            .as_ref()
            .unwrap_or_else(|| fingerprint::embedded_loaded_bank())
    }
}

#[derive(Debug)]
pub(crate) enum BankUpdateError {
    Incompatible(String),
    TooLarge(String),
    Host(PluginFault),
}

impl From<PluginFault> for BankUpdateError {
    fn from(value: PluginFault) -> Self {
        Self::Host(value)
    }
}

fn embedded_source() -> &'static RawSource {
    static SOURCE: OnceLock<RawSource> = OnceLock::new();
    SOURCE.get_or_init(|| {
        serde_json::from_str(SOURCE_JSON).expect("指纹库来源记录应可解析")
    })
}

/// 解析内置指纹库元信息（进程内缓存）。
pub(crate) fn embedded_info() -> BankInfo {
    static CACHE: OnceLock<BankInfo> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let source = embedded_source();
            parse_bank_info(
                BANK_JSON,
                source.repository.clone(),
                source.commit.clone(),
                "embedded".to_owned(),
                source.commit.clone(),
                None,
                Some(sha256_hex(BANK_JSON.as_bytes())),
            )
            .expect("内置指纹库 JSON 应可解析")
        })
        .clone()
}

fn embedded_active() -> Arc<ActiveBank> {
    static EMBEDDED: OnceLock<Arc<ActiveBank>> = OnceLock::new();
    EMBEDDED
        .get_or_init(|| {
            Arc::new(ActiveBank {
                info: embedded_info(),
                loaded: None,
            })
        })
        .clone()
}

fn active_cache() -> &'static RwLock<Option<Arc<ActiveBank>>> {
    static CACHE: OnceLock<RwLock<Option<Arc<ActiveBank>>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(None))
}

fn set_cached_active(bank: Arc<ActiveBank>) {
    let mut guard = active_cache()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(bank);
}

/// 读取当前生效的指纹库；首次访问时尝试从 `host.state` 水合热更新分片，
/// 若不存在或校验失败则回退到内置指纹库。
pub(crate) async fn active_bank(host: &HostClient) -> Arc<ActiveBank> {
    {
        let guard = active_cache()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
    }
    let hydrated = hydrate_override_from_state(host)
        .await
        .unwrap_or_else(embedded_active);
    set_cached_active(hydrated.clone());
    hydrated
}

async fn hydrate_override_from_state(host: &HostClient) -> Option<Arc<ActiveBank>> {
    let meta_record = host_calls::get_state(host, BANK_STATE_NAMESPACE, OVERRIDE_META_KEY)
        .await
        .ok()?
        .record?;
    let meta: OverrideMeta = serde_json::from_value(meta_record.value).ok()?;
    if meta.shard_count == 0 || meta.shard_count > MAX_SHARD_COUNT {
        return None;
    }
    let mut shards = Vec::with_capacity(meta.shard_count);
    for idx in 0..meta.shard_count {
        let key = format!("{}{idx}", meta.shard_prefix);
        let rec = host_calls::get_state(host, BANK_STATE_NAMESPACE, &key)
            .await
            .ok()?
            .record?;
        let shard: OverrideShard = serde_json::from_value(rec.value).ok()?;
        if shard.index != idx {
            return None;
        }
        shards.push(shard.b64);
    }
    let raw_bytes = decode_shards(&shards).ok()?;
    if raw_bytes.len() != meta.total_bytes || sha256_hex(&raw_bytes) != meta.sha256 {
        return None;
    }
    let json_str = std::str::from_utf8(&raw_bytes).ok()?;
    let loaded = fingerprint::parse_and_validate_bank(json_str).ok()?;
    let info = parse_bank_info(
        json_str,
        meta.source_repository,
        meta.source_commit,
        "override".to_owned(),
        embedded_source().commit.clone(),
        Some(meta.downloaded_at_ms),
        Some(meta.sha256),
    )
    .ok()?;
    Some(Arc::new(ActiveBank {
        info,
        loaded: Some(loaded),
    }))
}

/// 校验下载的指纹库（v6_portable 兼容门禁），分片持久化至 `host.state` 并立即切换。
pub(crate) async fn install_override(
    host: &HostClient,
    commit: String,
    raw_bytes: &[u8],
) -> Result<BankInfo, BankUpdateError> {
    if raw_bytes.is_empty() {
        return Err(BankUpdateError::Incompatible("下载的指纹库文件为空".to_owned()));
    }
    if raw_bytes.len() > MAX_BANK_DOWNLOAD_BYTES {
        return Err(BankUpdateError::TooLarge(format!(
            "指纹库体积（{} 字节）超过上限（{} 字节）",
            raw_bytes.len(),
            MAX_BANK_DOWNLOAD_BYTES
        )));
    }
    let json_str = std::str::from_utf8(raw_bytes)
        .map_err(|_| BankUpdateError::Incompatible("指纹库不是有效的 UTF-8 文本".to_owned()))?;

    // v6_portable 解码兼容门禁：解析 JSON、解码全部张量、验证候选与冒烟打分。
    let loaded = fingerprint::parse_and_validate_bank(json_str)
        .map_err(BankUpdateError::Incompatible)?;

    let downloaded_at_ms = now_ms();
    let digest = sha256_hex(raw_bytes);
    let info = parse_bank_info(
        json_str,
        UPSTREAM_REPOSITORY.to_owned(),
        commit.clone(),
        "override".to_owned(),
        embedded_source().commit.clone(),
        Some(downloaded_at_ms),
        Some(digest.clone()),
    )
    .map_err(BankUpdateError::Incompatible)?;

    let shards = encode_shards(raw_bytes, SHARD_RAW_BYTES);
    if shards.len() > MAX_SHARD_COUNT {
        return Err(BankUpdateError::TooLarge(format!(
            "指纹库分片数（{}）超过状态配额上限（{MAX_SHARD_COUNT}）",
            shards.len()
        )));
    }

    // 读取现有 override-meta 以计算下一代 generation，实现原子切换。
    let existing_meta =
        host_calls::get_state(host, BANK_STATE_NAMESPACE, OVERRIDE_META_KEY).await?;
    let prev_meta: Option<OverrideMeta> = existing_meta
        .record
        .as_ref()
        .and_then(|r| serde_json::from_value(r.value.clone()).ok());
    let next_gen = prev_meta.as_ref().map_or(1, |m| m.generation + 1);
    let shard_prefix = format!("override-g{next_gen}-");

    // 写入新代分片。
    for (idx, b64) in shards.iter().enumerate() {
        let key = format!("{shard_prefix}{idx}");
        let existing_shard = host_calls::get_state(host, BANK_STATE_NAMESPACE, &key).await?;
        host_calls::put_state(
            host,
            &StatePutRequest {
                namespace: BANK_STATE_NAMESPACE.to_owned(),
                key,
                value: json!(OverrideShard {
                    index: idx,
                    b64: b64.clone(),
                }),
                expected_version: existing_shard.record.map(|r| r.version),
            },
        )
        .await?;
    }

    // 原子提交 override-meta。
    let new_meta = OverrideMeta {
        generation: next_gen,
        source_repository: UPSTREAM_REPOSITORY.to_owned(),
        source_commit: commit,
        downloaded_at_ms,
        total_bytes: raw_bytes.len(),
        sha256: digest,
        shard_count: shards.len(),
        shard_prefix,
    };
    host_calls::put_state(
        host,
        &StatePutRequest {
            namespace: BANK_STATE_NAMESPACE.to_owned(),
            key: OVERRIDE_META_KEY.to_owned(),
            value: json!(new_meta),
            expected_version: existing_meta.record.map(|r| r.version),
        },
    )
    .await?;

    // 清理旧代分片（尽力而为，不阻塞切换）。
    if let Some(prev) = prev_meta {
        delete_shards_best_effort(host, &prev.shard_prefix, prev.shard_count).await;
    }

    let active = Arc::new(ActiveBank {
        info: info.clone(),
        loaded: Some(loaded),
    });
    set_cached_active(active);
    Ok(info)
}

/// 回滚到内置指纹库：删除覆盖元数据与分片并恢复内存缓存。
pub(crate) async fn rollback_to_embedded(host: &HostClient) -> Result<BankInfo, PluginFault> {
    let existing = host_calls::get_state(host, BANK_STATE_NAMESPACE, OVERRIDE_META_KEY).await?;
    if let Some(record) = existing.record {
        let prev_meta: Option<OverrideMeta> = serde_json::from_value(record.value).ok();
        let _ = host_calls::delete_state(
            host,
            &StateDeleteRequest {
                namespace: BANK_STATE_NAMESPACE.to_owned(),
                key: OVERRIDE_META_KEY.to_owned(),
                expected_version: record.version,
            },
        )
        .await?;
        if let Some(prev) = prev_meta {
            delete_shards_best_effort(host, &prev.shard_prefix, prev.shard_count).await;
        }
    }
    let embedded = embedded_active();
    set_cached_active(embedded.clone());
    Ok(embedded.info.clone())
}

pub(crate) async fn read_last_check(host: &HostClient) -> Option<BankCheckState> {
    let record = host_calls::get_state(host, BANK_STATE_NAMESPACE, BANK_CHECK_KEY)
        .await
        .ok()?
        .record?;
    serde_json::from_value(record.value).ok()
}

async fn delete_shards_best_effort(host: &HostClient, prefix: &str, count: usize) {
    for idx in 0..count {
        let key = format!("{prefix}{idx}");
        if let Ok(existing) = host_calls::get_state(host, BANK_STATE_NAMESPACE, &key).await {
            if let Some(rec) = existing.record {
                let _ = host_calls::delete_state(
                    host,
                    &StateDeleteRequest {
                        namespace: BANK_STATE_NAMESPACE.to_owned(),
                        key,
                        expected_version: rec.version,
                    },
                )
                .await;
            }
        }
    }
}

fn parse_bank_info(
    json_str: &str,
    source_repository: String,
    source_commit: String,
    active_source: String,
    embedded_commit: String,
    updated_at_ms: Option<u64>,
    sha256: Option<String>,
) -> Result<BankInfo, String> {
    let bank: RawBank =
        serde_json::from_str(json_str).map_err(|e| format!("指纹库元信息解析失败：{e}"))?;
    Ok(BankInfo {
        schema: bank.schema,
        built_at: bank.built_at,
        method_name: bank.method.name,
        model_count: bank.models.len(),
        models: bank
            .models
            .into_iter()
            .map(|model| BankModel {
                id: model.id,
                display_name: model.display_name,
                family: model.family,
            })
            .collect(),
        source_repository,
        source_commit,
        active_source,
        embedded_commit,
        updated_at_ms,
        sha256,
    })
}

pub(crate) fn is_valid_commit_sha(commit: &str) -> bool {
    (7..=40).contains(&commit.len()) && commit.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn encode_shards(raw: &[u8], chunk_size: usize) -> Vec<String> {
    raw.chunks(chunk_size).map(base64_encode).collect()
}

pub(crate) fn decode_shards(shards: &[String]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for s in shards {
        out.extend_from_slice(&base64_decode_strict(s)?);
    }
    Ok(out)
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode_strict(input: &str) -> Result<Vec<u8>, String> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err("Base64 分片长度无效".to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let a = val(chunk[0]).ok_or_else(|| "Base64 分片含非法字符".to_owned())?;
        let b = val(chunk[1]).ok_or_else(|| "Base64 分片含非法字符".to_owned())?;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        let c = if pad1 {
            0
        } else {
            val(chunk[2]).ok_or_else(|| "Base64 分片含非法字符".to_owned())?
        };
        let d = if pad2 {
            0
        } else {
            val(chunk[3]).ok_or_else(|| "Base64 分片含非法字符".to_owned())?
        };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((n >> 16) as u8);
        if !pad1 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !pad2 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

/// 纯 Rust SHA-256（FIPS 180-4），用于校验分片重组完整性，不引入额外依赖。
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn shard_roundtrip_and_size_bound() {
        let payload: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
        let shards = encode_shards(&payload, SHARD_RAW_BYTES);
        assert_eq!(shards.len(), 3);
        for shard in &shards {
            // 128 KiB Base64 编码后约 175 KiB，严格小于 256 KiB 状态值限制
            assert!(shard.len() < 180 * 1024);
        }
        let restored = decode_shards(&shards).expect("roundtrip decode");
        assert_eq!(restored, payload);
    }

    #[test]
    fn compatibility_gate_rejects_invalid_v6_portable() {
        let bad_missing = r#"{"schema":"v7","models":[]}"#;
        assert!(fingerprint::parse_and_validate_bank(bad_missing).is_err());

        let bad_tensors = r#"{
            "schema": "v6",
            "models": [{"id":"m1","display_name":"M1","family":"gpt","counts":[0]}],
            "v6_portable": {"M": 2, "present_sources": ["m1","m2"]}
        }"#;
        assert!(fingerprint::parse_and_validate_bank(bad_tensors).is_err());
    }

    #[test]
    fn commit_sha_validation() {
        assert!(is_valid_commit_sha("d4131b30243dfa05e70180b5eedde742103f1d73"));
        assert!(is_valid_commit_sha("d4131b3"));
        assert!(!is_valid_commit_sha("main"));
        assert!(!is_valid_commit_sha("../etc/passwd"));
        assert!(!is_valid_commit_sha("D4131B3"));
    }
}
