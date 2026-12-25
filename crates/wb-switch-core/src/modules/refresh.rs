//! Token 刷新与保活。
//!
//! 对照 server.py `refresh_account_token` / `ensure_fresh_token` /
//! `run_keepalive_cycle`。
//!
//! 防「切号后另一个号被顶替 / 掉登录」的核心约束（对齐 workbuddy-manager 的 #515 经验）：
//! WorkBuddy 的 refreshToken 是**一次性轮换**的，同一枚 RT 被并发提交两次，后到者会撞
//! `12153 invalid_grant: refresh token revoked`，甚至触发服务端吊销整条会话。
//! 因此本模块保证：
//! 1. **同账号刷新单飞**：进程内按 uid/id 分锁串行执行同一账号的刷新；
//! 2. **磁盘最新 token 采纳**：拿锁后与失败落盘前都重读 `accounts.json`，发现 RT 已被另一端
//!    换新时直接采纳磁盘结果，绝不拿旧 RT 再打上游；
//! 3. **只合并 token/状态字段，绝不整份覆盖快照**：失败回写时不会把并发另一端刚写好的新 token
//!    覆盖回旧值，也不会把本地备注等字段冲掉；
//! 4. **瞬时错误不误标 `needs_relogin`**：网络传输失败（code=-1）与 HTTP 429 限流只记本次返回的
//!    `refreshError`（不落盘），不把网络抖动误判成必须重新登录；
//! 5. **刷新成功后同步回官方 `.info`**：若刷新的是官方客户端当前登录的账号，把新 token 原子写回
//!    `.info`，借助官方客户端自带的 fs.watch 热加载，避免官方客户端拿旧 RT 二次刷新被重放吊销。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Mutex;

use crate::modules::account::{
    self, build_auth_headers, get_str, load_accounts, upsert_account, variant_of,
};
use crate::modules::auth_file;
use crate::modules::config::{
    accounts_file, http_request, load_checkin_config, norm_ts, now_ms, RunFlagGuard,
};

static KEEPALIVE_RUNNING: AtomicBool = AtomicBool::new(false);
/// 保活逐账号请求间隔：避免同一时刻集中向刷新接口发请求（防风控/防重放叠加）。
const KEEPALIVE_PACE_INTERVAL: Duration = Duration::from_millis(500);

// ---------------------------------------------------------------------------
// 同账号刷新单飞锁
// ---------------------------------------------------------------------------

type RefreshLocks = Mutex<HashMap<String, Arc<Mutex<()>>>>;

fn refresh_locks() -> &'static RefreshLocks {
    static LOCKS: OnceLock<RefreshLocks> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_key_of(account: &Value) -> String {
    if let Some(uid) = get_str(account, "uid") {
        return format!("uid:{uid}");
    }
    if let Some(id) = get_str(account, "id") {
        return format!("id:{id}");
    }
    // 既无 uid 又无 id 的临时对象按内容归并，保证同一凭据仍串行。
    let raw = serde_json::to_string(account).unwrap_or_default();
    format!("anon:{raw}")
}

async fn mutex_for_account(account: &Value) -> Arc<Mutex<()>> {
    let key = lock_key_of(account);
    let mut map = refresh_locks().lock().await;
    map.entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

// ---------------------------------------------------------------------------
// 磁盘记录局部合并与新鲜度判定（纯路径函数，单测用临时文件隔离）
// ---------------------------------------------------------------------------

fn load_accounts_array(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn find_index(accounts: &[Value], template: &Value) -> Option<usize> {
    if let Some(id) = get_str(template, "id") {
        if let Some(i) = accounts
            .iter()
            .position(|a| get_str(a, "id").as_deref() == Some(id.as_str()))
        {
            return Some(i);
        }
    }
    let uid = get_str(template, "uid")?;
    accounts
        .iter()
        .position(|a| get_str(a, "uid").as_deref() == Some(uid.as_str()))
}

fn read_live_account(path: &Path, template: &Value) -> Option<Value> {
    let accounts = load_accounts_array(path);
    find_index(&accounts, template).map(|i| accounts[i].clone())
}

/// 只对库中**已存在**的记录应用局部修改并原子写回；不在库中返回 None（绝不新增，
/// 避免并发刷新把一个刚被用户删除或仅作内存测试的对象复活进 `accounts.json`）。
fn edit_live_account(
    path: &Path,
    template: &Value,
    edit: impl FnOnce(&mut Value),
) -> Option<Value> {
    let mut accounts = load_accounts_array(path);
    let index = find_index(&accounts, template)?;
    edit(&mut accounts[index]);
    account::save_accounts_to_path(path, &accounts).ok()?;
    Some(accounts[index].clone())
}

fn refresh_token_str(acc: &Value) -> String {
    acc.get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 凭据新鲜度：刷新看 `refreshedAt`，扫码重登看 `createdAt`，取两者较大值（毫秒）。
fn freshness_ms(acc: &Value) -> i64 {
    let refreshed = acc.get("refreshedAt").and_then(Value::as_i64).unwrap_or(0);
    let created = acc.get("createdAt").and_then(Value::as_i64).unwrap_or(0);
    refreshed.max(created)
}

/// 磁盘上的 RT 非空且不同于我们手里这份，并且不比基线记录旧 → 说明已被另一端轮换。
fn disk_has_newer_token(disk: &Value, baseline: &Value) -> bool {
    let disk_rt = refresh_token_str(disk);
    let base_rt = refresh_token_str(baseline);
    !disk_rt.is_empty() && disk_rt != base_rt && freshness_ms(disk) >= freshness_ms(baseline)
}

/// 把刷新成功的新 token 合并进 `target`（只动 token/到期时间/刷新标记字段，不碰展示字段或
/// 其它进程刚写入的非 token 字段）。
fn apply_token_success(target: &mut Value, data: &Value, now: i64) {
    if let Some(new_at) = data
        .get("accessToken")
        .and_then(Value::as_str)
        .or_else(|| data.get("access_token").and_then(Value::as_str))
    {
        target["access_token"] = json!(new_at);
    }
    if let Some(new_rt) = data
        .get("refreshToken")
        .and_then(Value::as_str)
        .or_else(|| data.get("refresh_token").and_then(Value::as_str))
    {
        target["refresh_token"] = json!(new_rt);
    }
    // 官方接口只返回相对 expiresIn（秒），需换算为绝对时间戳
    let new_exp = norm_ts(data.get("expiresAt").or_else(|| data.get("expires_at"))).or_else(|| {
        data.get("expiresIn")
            .and_then(Value::as_i64)
            .map(|e| now + e * 1000)
    });
    if let Some(v) = new_exp {
        target["expiresAt"] = json!(v);
    }
    let fallback_rt_exp = norm_ts(
        target
            .get("auth_raw")
            .and_then(|a| a.get("refreshExpiresAt")),
    );
    let new_rt_exp = norm_ts(
        data.get("refreshExpiresAt")
            .or_else(|| data.get("refresh_expires_at")),
    )
    .or(fallback_rt_exp)
    .or_else(|| {
        data.get("refreshExpiresIn")
            .and_then(Value::as_i64)
            .map(|e| now + e * 1000)
    });
    if let Some(v) = new_rt_exp {
        target["refreshExpiresAt"] = json!(v);
    }
    target["refreshedAt"] = json!(now);
    if let Some(map) = target.as_object_mut() {
        map.remove("needs_relogin");
        map.remove("needs_relogin_reason");
    }
}

/// 把鉴权失效标记合并进 `target`（只改 `needs_relogin*`，绝不改动 token 字段）。
fn apply_token_failure(target: &mut Value, reason: &str) {
    target["needs_relogin"] = json!(true);
    target["needs_relogin_reason"] = json!(reason);
}

// ---------------------------------------------------------------------------
// URL 与请求头
// ---------------------------------------------------------------------------

/// 刷新接口 URL：域名与路径前缀都按账号自身档位选（缺档位字段 → 国内版，零回归）。
fn refresh_url_with_base(account: &Value, base_override: Option<&str>) -> String {
    match base_override {
        Some(base) => format!(
            "{}{}/auth/token/refresh",
            base.trim_end_matches('/'),
            variant_of(account).api_prefix()
        ),
        None => {
            let variant = variant_of(account);
            format!(
                "{}{}/auth/token/refresh",
                variant.api_endpoint(),
                variant.api_prefix()
            )
        }
    }
}

/// 构造刷新请求头：鉴权头 + 刷新会话头 + 官方同源 Origin/Referer。
///
/// `X-Auth-Refresh-Source: plugin` 必须保留：两个档位的官方客户端刷新时都发送该头，
/// 缺失时网关会把这次刷新判定成另一个 client 来源，国际版实测返回
/// `invalid_grant: Invalid refresh token`（code 12153）。抽成纯函数是为了让单测
/// 能把这个头固定住，避免将来被顺手删掉。
fn refresh_headers(account: &Value, refresh_token: &str) -> HashMap<String, String> {
    let mut headers = build_auth_headers(account);
    headers.insert("X-Refresh-Token".to_string(), refresh_token.to_string());
    headers.insert("X-Auth-Refresh-Source".to_string(), "plugin".to_string());
    // Origin/Referer 与刷新目标域保持一致（与 workbuddy-manager 对齐，降低网关来源风控误判）。
    let origin = variant_of(account).api_endpoint();
    headers.insert("Origin".to_string(), origin.to_string());
    headers.insert("Referer".to_string(), format!("{origin}/"));
    headers.insert("X-CodeBuddy-Request".to_string(), "1".to_string());
    headers
}

// ---------------------------------------------------------------------------
// 刷新主流程
// ---------------------------------------------------------------------------

/// 刷新单账号 token（POST /v2/plugin/auth/token/refresh），成功则局部合并落盘并返回新账号。
pub async fn refresh_account_token(account: Value) -> Value {
    refresh_account_token_at(account, &accounts_file(), None).await
}

/// 可注入存储路径与刷新基址的实现（生产路径调用时 path 即 `accounts_file()`）。
async fn refresh_account_token_at(
    account: Value,
    accounts_path: &Path,
    base_override: Option<&str>,
) -> Value {
    // 1. 同账号单飞：同一进程内同一 uid/id 只放一个刷新在途，其余在锁上等待。
    let mutex = mutex_for_account(&account).await;
    let _guard = mutex.lock().await;

    // 2. 拿锁后重读磁盘：若 RT 已被前一个在途刷新（或扫码重登）换新，直接采纳，不再打上游。
    let mut working = if let Some(disk) = read_live_account(accounts_path, &account) {
        if disk_has_newer_token(&disk, &account) {
            return disk;
        }
        disk
    } else {
        account.clone()
    };
    let start_freshness = freshness_ms(&working);
    let previous_access_token = working
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_string);
    let rt = refresh_token_str(&working);

    if rt.is_empty() {
        let reason = "缺少 refresh token，无法刷新，需重新登录".to_string();
        apply_token_failure(&mut working, &reason);
        edit_live_account(accounts_path, &working, |entry| {
            apply_token_failure(entry, &reason)
        });
        return working;
    }

    let headers = refresh_headers(&working, &rt);
    // 刷新必须走账号自身档位的域名：把国际版 token 打到国内网关等于登录失效。
    let url = refresh_url_with_base(&working, base_override);
    let resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;
    let code = resp.get("code").and_then(Value::as_i64).unwrap_or(-1);

    // 3. 网络传输失败或 429 限流：不是凭证失效，绝不落盘 needs_relogin。
    if code == -1 || code == 429 {
        let msg = resp
            .get("message")
            .or_else(|| resp.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        let reason = if code == 429 {
            format!("刷新接口限流(HTTP 429): {msg}，稍后自动重试")
        } else {
            format!("刷新网络异常(code=-1): {msg}，稍后自动重试")
        };
        working["refreshError"] = json!(reason);
        return working;
    }

    // 4. 业务 / 鉴权失败：回读磁盘确认是否已被另一进程换新（跨进程兜底），是则采纳而非判死。
    if code != 0 && code != 200 {
        let msg = resp
            .get("message")
            .or_else(|| resp.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        let reason = format!("刷新失败(code={code}): {msg}");
        return persist_failure_or_adopt(accounts_path, &working, &rt, start_freshness, &reason);
    }

    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let has_new_at = data
        .get("accessToken")
        .and_then(Value::as_str)
        .or_else(|| data.get("access_token").and_then(Value::as_str))
        .is_some();
    if !has_new_at {
        return persist_failure_or_adopt(
            accounts_path,
            &working,
            &rt,
            start_freshness,
            "刷新响应缺少 accessToken",
        );
    }

    // 5. 成功：在磁盘最新记录上局部合并 token 字段（保留并发写入的非 token 字段与最新值）。
    let now = now_ms();
    let saved = edit_live_account(accounts_path, &working, |entry| {
        apply_token_success(entry, &data, now)
    });
    let mut result = match saved {
        Some(saved) => saved,
        None => {
            apply_token_success(&mut working, &data, now);
            working
        }
    };

    // 6. 生产路径下若刷新的是官方客户端当前登录的账号，同步回 `.info` 供 fs.watch 热加载，
    //    防止官方客户端内存里的旧 RT 在下次自刷新时触发重放吊销。
    if accounts_path == accounts_file() {
        auth_file::sync_refreshed_tokens_to_auth_file(&result, variant_of(&result));
    }

    // Windows 不执行 apiKeyHelper；当前 CLI 账号刷新后同步 settings env。
    if cfg!(windows) {
        let _ = crate::modules::codebuddy_cli::sync_windows_env_for_account(
            &result,
            previous_access_token.as_deref(),
        );
    }
    if let Some(map) = result.as_object_mut() {
        map.remove("refreshError");
    }
    result
}

fn persist_failure_or_adopt(
    accounts_path: &Path,
    working: &Value,
    tried_rt: &str,
    start_freshness: i64,
    reason: &str,
) -> Value {
    if let Some(disk) = read_live_account(accounts_path, working) {
        let disk_rt = refresh_token_str(&disk);
        // 网络请求期间另一端已写入新 token：直接采纳磁盘新凭据，不覆盖也不误标 needs_relogin。
        if !disk_rt.is_empty() && disk_rt != tried_rt && freshness_ms(&disk) > start_freshness {
            return disk;
        }
        // 否则只在最新磁盘记录上打状态标记（保留磁盘上已有的 token 字段）。
        if let Some(saved) = edit_live_account(accounts_path, &disk, |entry| {
            apply_token_failure(entry, reason)
        }) {
            return saved;
        }
        let mut local = disk;
        apply_token_failure(&mut local, reason);
        return local;
    }
    let mut local = working.clone();
    apply_token_failure(&mut local, reason);
    local
}

/// 惰性刷新：expiresAt 缺失或剩余 < lazy_refresh_hours 则刷新。返回最新账号。
pub async fn ensure_fresh_token(mut account: Value, cfg: &Value) -> Value {
    let lazy_h = cfg
        .get("lazy_refresh_hours")
        .and_then(|v| v.as_i64())
        .unwrap_or(24);
    let exp = account.get("expiresAt").and_then(|v| v.as_i64());
    let stale = match exp {
        Some(e) => now_ms() >= e || e - now_ms() < lazy_h * 3600 * 1000,
        None => true,
    };
    let has_rt = !refresh_token_str(&account).is_empty();
    if stale && has_rt {
        account = refresh_account_token(account).await;
    }
    account
}

/// 保活检查：每天由后台调用一次。`keepalive_days > 0` 时仅刷新剩余不足该天数的账号；
/// `keepalive_days <= 0` 时仍保留「全量刷新」的兼容语义（但受同账号单飞与同步 `.info` 保护）。
///
/// 为什么要谨慎全量刷：refreshToken 每次轮换都会作废上一份，而官方桌面客户端本身也在
/// 独立管理同一份会话——多余的无谓轮换只会放大两边 RT 不一致的概率。默认阈值已改为 3 天。
pub async fn run_keepalive_cycle() -> Value {
    let Some(_guard) = RunFlagGuard::try_acquire(&KEEPALIVE_RUNNING) else {
        return json!({"skipped": "already_running"});
    };
    let cfg = load_checkin_config();
    let keep_days = cfg
        .get("keepalive_days")
        .and_then(Value::as_i64)
        .unwrap_or(3);
    let accounts = load_accounts();
    let total = accounts.len();
    let mut results: Vec<Value> = Vec::new();
    let mut attempted_any = false;
    for mut acc in accounts {
        let exp = acc.get("expiresAt").and_then(Value::as_i64);
        let stale = keep_days <= 0
            || match exp {
                Some(e) => now_ms() >= e || e - now_ms() < keep_days * 24 * 3600 * 1000,
                None => true,
            };
        if !stale {
            continue;
        }
        if refresh_token_str(&acc).is_empty() {
            acc["needs_relogin"] = json!(true);
            acc["needs_relogin_reason"] = json!("缺少 refresh token，无法保活，需重新登录");
            let _ = upsert_account(&acc);
            results.push(json!({
                "email": account::account_display_name(&acc),
                "status": "missing_rt",
            }));
            continue;
        }
        // 逐账号间隔限速：不要把全量账号同一瞬间打进刷新接口。
        if attempted_any {
            tokio::time::sleep(KEEPALIVE_PACE_INTERVAL).await;
        }
        attempted_any = true;
        let fresh = refresh_account_token(acc).await;
        let needs_relogin = fresh.get("needs_relogin").and_then(Value::as_bool) == Some(true);
        let transient_err = fresh
            .get("refreshError")
            .and_then(Value::as_str)
            .map(str::to_string);
        let failed = needs_relogin || transient_err.is_some();
        let error = if needs_relogin {
            fresh
                .get("needs_relogin_reason")
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            transient_err
        };
        results.push(json!({
            "email": account::account_display_name(&fresh),
            "status": if failed { "failed" } else { "ok" },
            "error": error,
        }));
    }
    json!({"checked": total, "refreshed": results})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn refresh_url(account: &Value) -> String {
        refresh_url_with_base(account, None)
    }

    #[test]
    fn refresh_url_follows_account_variant() {
        assert_eq!(
            refresh_url(&json!({"uid": "u-1"})),
            format!(
                "{}/v2/plugin/auth/token/refresh",
                crate::modules::variant::WbVariant::Cn.api_endpoint()
            )
        );
        assert_eq!(
            refresh_url(&json!({"uid": "u-1", "access_token": "t"})),
            "https://www.codebuddy.cn/v2/plugin/auth/token/refresh"
        );
        assert_eq!(
            refresh_url(&json!({"uid": "u-2", "variant": "ai"})),
            format!(
                "{}/v2/plugin/auth/token/refresh",
                crate::modules::variant::WbVariant::Ai.api_endpoint()
            )
        );
        assert_ne!(
            refresh_url(&json!({"variant": "ai"})),
            refresh_url(&json!({"variant": "cn"}))
        );
    }

    #[test]
    fn refresh_headers_always_declare_plugin_refresh_source() {
        let cases = [
            json!({"uid": "u-cn", "access_token": "at", "refresh_token": "rt"}),
            json!({"uid": "u-cn", "access_token": "at", "variant": "cn"}),
            json!({"uid": "u-ai", "access_token": "at", "variant": "ai"}),
        ];
        for account in cases {
            let headers = refresh_headers(&account, "rt-value");
            assert_eq!(
                headers.get("X-Auth-Refresh-Source").map(String::as_str),
                Some("plugin")
            );
            assert_eq!(
                headers.get("X-Refresh-Token").map(String::as_str),
                Some("rt-value")
            );
            assert!(!headers.contains_key("platform"));
        }
    }

    fn write_temp_accounts(name: &str, accounts: &[Value]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wb_switch_refresh_test_{name}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        account::save_accounts_to_path(&path, accounts).unwrap();
        path
    }

    fn cleanup_temp(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn failure_patch_preserves_newer_token_written_by_concurrent_winner() {
        let path = write_temp_accounts(
            "merge_failure",
            &[json!({
                "id": "a1", "uid": "u1", "note": "备注别丢",
                "access_token": "AT_NEW", "refresh_token": "RT_NEW", "expiresAt": 9999999999999i64,
            })],
        );
        let stale = json!({
            "id": "a1", "uid": "u1",
            "access_token": "AT_OLD", "refresh_token": "RT_OLD", "expiresAt": 1,
        });
        let updated = edit_live_account(&path, &stale, |entry| {
            apply_token_failure(entry, "测试失败")
        })
        .unwrap();
        assert_eq!(updated["access_token"], "AT_NEW");
        assert_eq!(updated["refresh_token"], "RT_NEW");
        assert_eq!(updated["note"], "备注别丢");
        assert_eq!(updated["needs_relogin"], true);
        cleanup_temp(&path);
    }

    #[test]
    fn disk_adoption_detects_newer_rt_by_freshness() {
        let base = json!({
            "uid": "u1", "refresh_token": "RT1", "refreshedAt": 1000,
        });
        let rotated = json!({
            "uid": "u1", "refresh_token": "RT2", "refreshedAt": 2000,
        });
        assert!(disk_has_newer_token(&rotated, &base));
        let older = json!({
            "uid": "u1", "refresh_token": "RT_OLD", "refreshedAt": 500,
        });
        assert!(!disk_has_newer_token(&older, &base));
    }

    /// 在 127.0.0.1 随机端口起一个极简 HTTP 刷新桩：模拟一次性轮换的 refreshToken，
    /// 同一 RT 第二次出现即返回 12153（重放吊销）。
    async fn spawn_rotating_refresh_stub() -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let duplicates = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let dups_srv = duplicates.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let hits_c = hits_srv.clone();
                let dups_c = dups_srv.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let rt_header = text
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("x-refresh-token") {
                                Some(v.trim().to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default();
                    hits_c.fetch_add(1, AtomicOrdering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    let (status, body) = if rt_header == "RT_V1" {
                        let seq = hits_c.load(AtomicOrdering::SeqCst);
                        (
                            "200 OK",
                            json!({
                                "code": 0,
                                "data": {
                                    "accessToken": format!("AT_NEW_{seq}"),
                                    "refreshToken": "RT_V2",
                                    "expiresIn": 2592000,
                                }
                            })
                            .to_string(),
                        )
                    } else {
                        dups_c.fetch_add(1, AtomicOrdering::SeqCst);
                        (
                            "200 OK",
                            json!({
                                "code": 12153,
                                "message": "invalid_grant: refresh token revoked"
                            })
                            .to_string(),
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), hits, duplicates)
    }

    /// 核心回归：8 个并发刷新请求同时拿着同一个 RT_V1 进来，只应打一次上游，
    /// 全部拿到同一份新 token，且库中不残留 needs_relogin。
    #[tokio::test]
    async fn concurrent_refreshes_are_single_flight_and_share_new_token() {
        let (base, hits, duplicates) = spawn_rotating_refresh_stub().await;
        let path = write_temp_accounts(
            "single_flight",
            &[json!({
                "id": "acc-concurrent", "uid": "u-concurrent",
                "access_token": "AT_V1", "refresh_token": "RT_V1",
                "expiresAt": now_ms() - 1000,
            })],
        );
        let template = read_live_account(&path, &json!({"id": "acc-concurrent"})).unwrap();

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let base = base.clone();
                let path = path.clone();
                let tpl = template.clone();
                tokio::spawn(async move { refresh_account_token_at(tpl, &path, Some(&base)).await })
            })
            .collect();
        let mut results = Vec::new();
        for h in handles {
            results.push(h.await.unwrap());
        }

        assert_eq!(hits.load(AtomicOrdering::SeqCst), 1, "上游刷新只应被打一次");
        assert_eq!(
            duplicates.load(AtomicOrdering::SeqCst),
            0,
            "不应产生重放 12153"
        );
        for r in &results {
            assert_eq!(r["refresh_token"], "RT_V2", "所有并发调用方都应拿到新 RT");
            assert!(r.get("needs_relogin").is_none());
        }
        let disk = read_live_account(&path, &json!({"id": "acc-concurrent"})).unwrap();
        assert_eq!(disk["refresh_token"], "RT_V2");
        assert!(disk.get("needs_relogin").is_none());
        cleanup_temp(&path);
    }

    /// 网络异常不应标记 needs_relogin（既不落盘也不污染返回记录）。
    #[tokio::test]
    async fn network_error_does_not_mark_needs_relogin() {
        let path = write_temp_accounts(
            "network_err",
            &[json!({
                "id": "acc-net", "uid": "u-net",
                "access_token": "AT_OLD", "refresh_token": "RT_NET",
            })],
        );
        let tpl = read_live_account(&path, &json!({"id": "acc-net"})).unwrap();
        // 连接一个已关闭的本地端口，立即得到传输错误（code=-1）。
        let res = refresh_account_token_at(tpl, &path, Some("http://127.0.0.1:1")).await;
        assert!(
            res.get("needs_relogin").is_none(),
            "网络抖动不能判需重新登录"
        );
        assert!(res.get("refreshError").is_some(), "返回值应带临时错误说明");
        let disk = read_live_account(&path, &json!({"id": "acc-net"})).unwrap();
        assert!(
            disk.get("needs_relogin").is_none(),
            "磁盘上也不应落盘 needs_relogin"
        );
        assert_eq!(disk["refresh_token"], "RT_NET");
        cleanup_temp(&path);
    }
}
