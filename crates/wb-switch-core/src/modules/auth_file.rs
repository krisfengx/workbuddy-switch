//! 官方认证文件 `workbuddy-desktop.info` 的路径与读写（四段 JSON）。
//!
//! 对照 server.py `auth_file_path` / `workbuddy_app_path` / `read_auth_file` /
//! `import_from_auth_file`。切换写入（build_account_obj / build_auth_obj /
//! write_account_to_auth_file）在阶段 2 随 switch.rs 落地。

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use crate::modules::account::{get_str, secret_value};
use crate::modules::config::{atomic_write, backup_dir, now_ms, utc_iso};
use crate::modules::variant::WbVariant;

/// WorkBuddy 官方认证文件旧路径（按档位，与 cockpit 一致）。
pub fn auth_file_path(variant: WbVariant) -> PathBuf {
    variant.auth_file_path()
}

/// 客户端当前实际读取的认证文件路径（已迁移则指向数据根 `auth/`，否则旧路径）。
pub fn active_auth_file_path(variant: WbVariant) -> PathBuf {
    variant.active_auth_file_path()
}

/// WorkBuddy 应用路径（按档位）。
pub fn workbuddy_app_path(variant: WbVariant) -> PathBuf {
    #[cfg(target_os = "macos")]
    return crate::modules::process::macos_workbuddy_app_path(variant);

    #[cfg(target_os = "windows")]
    {
        // 探测顺序：运行进程 Path → 缓存 → 注册表 → 环境变量/盘符扫描。
        // 都找不到时返回 LOCALAPPDATA 默认路径，供启动失败文案写出尝试路径。
        if let Some(exe) = crate::modules::process::windows_workbuddy_exe_path(variant) {
            return exe;
        }
        crate::modules::process::windows_default_app_path(variant)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return variant.linux_app_path();
}

/// 读取认证文件 JSON；不存在或解析失败返回 None。
///
/// 读客户端当前实际在用的路径（5.13.1+ 国内版迁移后为数据根 `auth/`）。
pub fn read_auth_file(variant: WbVariant) -> Option<Value> {
    read_auth_file_at(&active_auth_file_path(variant))
}

/// 读取指定路径的认证文件（单测注入临时登录态文件用）。
pub fn read_auth_file_at(path: &Path) -> Option<Value> {
    if !path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 切换前备份当前认证文件，返回备份路径。对照 server.py `backup_auth_file`。
pub fn backup_auth_file(variant: WbVariant) -> Option<PathBuf> {
    let path = active_auth_file_path(variant);
    if !path.exists() {
        // 迁移后的新路径尚无内容时回落旧路径备份，避免丢失切换前登录态。
        let legacy = auth_file_path(variant);
        if legacy != path && legacy.exists() {
            let dir = backup_dir();
            std::fs::create_dir_all(&dir).ok()?;
            let dest = dir.join(variant.backup_file_name(&utc_iso()));
            std::fs::copy(&legacy, &dest).ok()?;
            return Some(dest);
        }
        return None;
    }
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let ts = utc_iso();
    let dest = dir.join(variant.backup_file_name(&ts));
    std::fs::copy(&path, &dest).ok()?;
    Some(dest)
}

/// 从账号库记录构造官方 account 字段。对照 server.py `build_account_obj`。
pub fn build_account_obj(acc: &Value) -> Value {
    let mut obj: Map<String, Value> = match acc.get("profile_raw") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    obj.insert(
        "uid".to_string(),
        acc.get("uid").cloned().unwrap_or_else(|| json!("")),
    );
    obj.insert(
        "nickname".to_string(),
        acc.get("nickname").cloned().unwrap_or_else(|| json!("")),
    );
    setdefault(&mut obj, "type", json!("personal"));
    setdefault(&mut obj, "accountType", json!(""));
    setdefault(&mut obj, "idp", json!(""));
    setdefault(&mut obj, "oneidAccountId", json!(""));
    setdefault(&mut obj, "areaInfoComplete", json!(false));
    setdefault(&mut obj, "isCurrentOneIdEnterprise", json!(false));
    setdefault(&mut obj, "isCurrentOneIdPersonal", json!(false));
    setdefault(&mut obj, "isFirstLogin", json!(false));
    setdefault(&mut obj, "isCreator", json!(false));
    setdefault(&mut obj, "isAdmin", json!(false));
    setdefault(&mut obj, "uin", json!(""));
    setdefault(&mut obj, "phoneNumber", json!(""));
    setdefault(&mut obj, "lastLogin", json!(true));
    setdefault(&mut obj, "logOutEnable", json!(false));
    setdefault(&mut obj, "pluginEnabled", json!(true));
    setdefault(
        &mut obj,
        "deployStatus",
        json!({"statusCode": 0, "statusMsg": "", "detailMsg": ""}),
    );
    setdefault(
        &mut obj,
        "sso",
        json!({"domain": "", "domainModifiedTimes": 0}),
    );
    Value::Object(obj)
}

/// 解析明文 JWT 的 payload claims（仅本地 base64url 解码，不验签、不发请求）。
fn jwt_claims(token: &Value) -> Option<Map<String, Value>> {
    let raw = token.as_str()?.trim();
    let mut parts = raw.split('.');
    let _header = parts.next()?;
    let payload = parts.next()?;
    if payload.is_empty() {
        return None;
    }
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload))
        .ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .as_object()
        .cloned()
}

/// access_token 是否来自网页 / 手机号登录通道（JWT 带 `platform: web`）。
///
/// 实测这类会话被写入 `.info` 交给官方桌面端后约 30 秒内会被服务端判定失效：
/// 官方客户端刷新 token 收到 401，随即调用 `/v2/plugin/auth/logout` 吊销整条会话，
/// 表现为「切过去就秒退、refresh token revoked」。微信/QQ 扫码登录得到的会话没有
/// `platform` 声明，桌面端可长期保持。
pub fn is_web_platform_session(acc: &Value) -> bool {
    let Some(token) = secret_value(acc, "access_token") else {
        return false;
    };
    jwt_claims(&token)
        .and_then(|claims| {
            claims
                .get("platform")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|platform| platform.eq_ignore_ascii_case("web"))
}

fn epoch_ms_to_sec_ts(v: i64) -> i64 {
    // 兼容历史数据中秒级时间戳（小于 10^11 视为秒）。
    if v > 0 && v < 100_000_000_000 {
        v * 1000
    } else {
        v
    }
}

fn jwt_exp_ms(token: &Value) -> Option<i64> {
    jwt_claims(token)?
        .get("exp")?
        .as_i64()
        .map(|sec| sec * 1000)
}

/// 从账号库记录构造官方 auth 字段。
///
/// 干净构造，不从 `auth_raw` 克隆旧字段：账号刷新后 `refresh_token` / `session_state`
/// 已轮换，而 `auth_raw` 仍是初次入库时的旧响应，把旧 `sessionState`、旧 `expiresIn` /
/// `refreshExpiresIn` 写进 `.info` 会让官方客户端带着不一致的会话元数据请求而被网关判 401。
/// （对齐 workbuddy-manager 的 `build_session`：只写官方客户端需要的确定字段，时间一律重算。）
pub fn build_auth_obj(acc: &Value) -> Value {
    let mut obj: Map<String, Value> = Map::new();
    let at_secret = secret_value(acc, "access_token").unwrap_or_else(|| json!(""));
    let rt_secret = secret_value(acc, "refresh_token").unwrap_or_else(|| json!(""));
    let token_type = acc
        .get("token_type")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Bearer")
        .to_string();
    let now = now_ms();

    obj.insert("accessToken".to_string(), at_secret.clone());
    obj.insert("refreshToken".to_string(), rt_secret.clone());
    obj.insert("tokenType".to_string(), token_type.into());
    obj.insert(
        "domain".to_string(),
        get_str(acc, "domain").unwrap_or_default().into(),
    );
    obj.insert("lastRefreshTime".to_string(), json!(now));
    obj.insert(
        "scope".to_string(),
        "openid profile offline_access".to_string().into(),
    );
    // 不写 notBeforePolicy / sessionState（与 workbuddy-manager build_session 一致）：
    // refresh 后 Keycloak session_state 可能变化，写入非官方来源的 sessionState 易触发客户端校验失败。

    // expiresAt 一律毫秒；expiresIn 按剩余秒数重算，不沿用 auth_raw 的旧值。
    let expires_at = acc
        .get("expiresAt")
        .and_then(|v| v.as_i64())
        .map(epoch_ms_to_sec_ts)
        .or_else(|| jwt_exp_ms(&at_secret));
    if let Some(expires_at) = expires_at {
        obj.insert("expiresAt".to_string(), json!(expires_at));
        obj.insert(
            "expiresIn".to_string(),
            json!(((expires_at - now) / 1000).max(0)),
        );
    } else {
        obj.insert("expiresIn".to_string(), json!(0));
    }

    // refreshExpiresAt 优先取账号自身的 refreshExpiresAt（refresh.rs 每次刷新都会更新），
    // 其次解析 refreshToken JWT 的 exp；只有都缺失才回退到 expiresAt。
    // 历史实现错把 refresh_exp 回退到 expires_at，导致 refreshExpiresIn 只剩不到一个月。
    let refresh_exp = acc
        .get("refreshExpiresAt")
        .and_then(|v| v.as_i64())
        .or_else(|| {
            acc.get("auth_raw")
                .and_then(|r| r.get("refreshExpiresAt"))
                .and_then(|v| v.as_i64())
        })
        .map(epoch_ms_to_sec_ts)
        .or_else(|| jwt_exp_ms(&rt_secret))
        .or(expires_at);
    if let Some(refresh_exp) = refresh_exp {
        obj.insert("refreshExpiresAt".to_string(), json!(refresh_exp));
        obj.insert(
            "refreshExpiresIn".to_string(),
            json!(((refresh_exp - now) / 1000).max(0)),
        );
    } else {
        obj.insert("refreshExpiresIn".to_string(), json!(0));
    }

    Value::Object(obj)
}

/// 保活/手动刷新成功后，若该账号正是官方客户端当前登录的账号，把新 token 同步写回 `.info`。
///
/// 为什么必须同步：refresh_token 是一次性轮换的。Switch 在后台把 R1 刷成 R2 后，若官方
/// WorkBuddy 仍持有内存里的 R1，它下一次用 R1 刷新就会被服务端判重放而吊销整条会话（12153），
/// 甚至触发官方客户端自动登出并注销服务端会话。
/// WorkBuddy 5.x 对 `.info` 有 fs.watch（`Auth storage changed externally; reconciling`），
/// 原子替换写回后官方客户端会自动重载新会话，不需要重启进程。
///
/// 安全边界：
/// - 只更新 `.info` 当前 `uid` 与刷新账号 `uid` 一致的文件；
/// - 存在 `.logged-out` 退出标记时跳过（不违背用户的主动登出）；
/// - 任何失败只打日志、不阻断刷新结果落盘。
pub fn sync_refreshed_tokens_to_auth_file(acc: &Value, variant: WbVariant) {
    let active = active_auth_file_path(variant);
    let legacy = auth_file_path(variant);
    let mut candidates = vec![active];
    if legacy != candidates[0] {
        candidates.push(legacy);
    }
    for path in candidates {
        if sync_refreshed_to_path(acc, &path) {
            eprintln!(
                "[auth] 已将刷新后的 token 同步到官方登录态文件: {}",
                path.display()
            );
        }
    }
}

/// 单路径同步（返回是否写入）；独立出来便于单测在临时文件上验证 uid 门禁与退出标记保护。
fn sync_refreshed_to_path(acc: &Value, path: &Path) -> bool {
    let plain_non_empty = |key: &str| {
        acc.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    if !plain_non_empty("refresh_token") || !plain_non_empty("access_token") {
        return false;
    }
    let Some(uid) = get_str(acc, "uid") else {
        return false;
    };
    if !path.is_file() || logout_marker_path(path).exists() {
        return false;
    }
    let Some(existing) = read_auth_file_at(path) else {
        return false;
    };
    let file_uid = get_str(&existing, "uid")
        .or_else(|| existing.get("account").and_then(|a| get_str(a, "uid")));
    if file_uid.as_deref() != Some(uid.as_str()) {
        return false;
    }
    let mut next = existing;
    next["auth"] = build_auth_obj(acc);
    let content = match serde_json::to_string_pretty(&next) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[auth] 序列化同步登录态失败: {e}");
            return false;
        }
    };
    match atomic_write(path, &content) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[auth] 同步 token 到 {} 失败: {e}", path.display());
            false
        }
    }
}

/// 把账号写入官方认证文件（原子写 + 写后校验）。对照 server.py `write_account_to_auth_file`。
///
/// 5.13.1+ 国内版迁移后客户端读数据根 `auth/`，但旧 `CodeBuddyExtension` 路径仍可能被
/// 其它组件或旧版本读取；两处都写并各自清理退出标记，保证切换对任何读取方都生效。
/// 未迁移时两处路径相同，只写一次。
pub fn write_account_to_auth_file(acc: &Value, variant: WbVariant) -> Result<(), String> {
    let active = active_auth_file_path(variant);
    let legacy = auth_file_path(variant);
    write_account_to_auth_file_at(acc, &active)?;
    if legacy != active {
        write_account_to_auth_file_at(acc, &legacy)?;
    }
    sync_skeleton_account_snapshot(acc, variant);
    Ok(())
}

/// 同步首屏骨架缓存（workbuddy-manager `_update_snapshot` 同款，仅在该目录已存在时写）。
/// 不更新会导致冷启动/重载瞬间先显示旧账号昵称，引发前端短暂读旧身份。
fn sync_skeleton_account_snapshot(acc: &Value, variant: WbVariant) {
    let dir = variant.data_root().join("storage").join("skeleton");
    if !dir.is_dir() {
        return;
    }
    let path = dir.join("account-snapshot.json");
    let mut old_edition = json!("free");
    let mut old_is_pro = json!(false);
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(p) = v.get("primary") {
                if let Some(ed) = p.get("editionType") {
                    old_edition = ed.clone();
                }
                if let Some(pro) = p.get("isPro") {
                    old_is_pro = pro.clone();
                }
            }
        }
    }
    let nickname = match acc.get("nickname").and_then(Value::as_str) {
        Some(s) => Value::String(s.to_string()),
        None => Value::String(String::new()),
    };
    let payload = json!({
        "primary": {
            "version": 1,
            "uid": acc.get("uid").cloned().unwrap_or_else(|| json!("")),
            "nickname": nickname,
            "type": acc.get("type").and_then(Value::as_str).unwrap_or("personal"),
            "editionType": old_edition,
            "isPro": old_is_pro,
            "savedAt": now_ms(),
        }
    });
    if let Ok(content) = serde_json::to_string_pretty(&payload) {
        if let Err(e) = atomic_write(&path, &content) {
            eprintln!("[auth] 写入首屏骨架快照失败（忽略）: {e}");
        }
    }
}

fn write_account_to_auth_file_at(acc: &Value, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let account_obj = build_account_obj(acc);
    let auth_obj = build_auth_obj(acc);

    // 对齐 workbuddy-manager build_session 与官方单会话结构：accounts / allAccounts 只放目标
    // 账号一个对象。旧实现把历史账号残留合并进去，会出现多个 lastLogin=true 的档案并存，
    // 干扰官方客户端的会话归属与权限上下文判定。
    let single_list = vec![account_obj.clone()];

    let session = json!({
        "account": &account_obj,
        "auth": &auth_obj,
        "accounts": &single_list,
        "allAccounts": &single_list,
    });
    let content = serde_json::to_string_pretty(&session).map_err(|e| e.to_string())?;
    if let Err(e) = atomic_write(path, &content) {
        eprintln!("[auth] atomic_write FAILED: {e}");
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(
                "无权限写入认证文件：请打开 系统设置→隐私与安全性→App 管理，允许本 App 控制 WorkBuddy 的数据（或为其开启『完全磁盘访问』后重试）"
                    .to_string(),
            );
        }
        return Err(e.to_string());
    }

    // 写后校验：按值比较（token 可能是明文字符串，也可能是 WorkBuddy 5.6 加密信封对象）
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let written_token = written
        .get("auth")
        .and_then(|a| a.get("accessToken"))
        .cloned()
        .unwrap_or(Value::Null);
    let expect_token = auth_obj.get("accessToken").cloned().unwrap_or(Value::Null);
    if written_token != expect_token {
        return Err("认证文件写后校验失败，未写入目标账号".to_string());
    }

    // WorkBuddy 优先读取退出标记：即使认证文件已有凭据，标记仍存在时也视为未登录。
    // 必须在写入及校验成功后清理；失败时保留退出状态，并阻止调用方报告切换成功。
    let marker = logout_marker_path(path);
    match std::fs::remove_file(&marker) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "清理 WorkBuddy 退出标记失败（{}）：{error}",
                marker.display()
            ));
        }
    }
    Ok(())
}

/// 官方退出标记是在完整认证文件名后追加后缀，不能替换 `.info` 扩展名。
fn logout_marker_path(auth_path: &Path) -> PathBuf {
    let mut marker = auth_path.as_os_str().to_os_string();
    marker.push(".logged-out");
    PathBuf::from(marker)
}

fn setdefault(map: &mut Map<String, Value>, key: &str, value: Value) {
    if !map.contains_key(key) {
        map.insert(key.to_string(), value);
    }
}

/// 从当前 WorkBuddy 登录态导入账号。对照 server.py `import_from_auth_file`。
pub fn import_from_auth_file(variant: WbVariant) -> Option<Value> {
    imported_account_from_root(read_auth_file(variant)?, variant)
}

fn imported_account_from_root(root: Value, variant: WbVariant) -> Option<Value> {
    let account_obj = root
        .get("account")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let auth_obj = root
        .get("auth")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));

    let uid = get_str(&root, "uid").or_else(|| get_str(&account_obj, "uid"));
    let uid = uid.or_else(|| get_str(&account_obj, "id"));
    // WorkBuddy 5.6 起 nickname/accessToken/refreshToken 可能是 `{$wbEncrypted, envelope}`
    // 加密信封：这里必须原样保留（secret_value），不能 get_str 强转字符串——
    // 否则 accessToken 取不到导致导入恒 400，切换写回时也会把信封覆盖成空串。
    let nickname = secret_value(&root, "nickname")
        .or_else(|| secret_value(&root, "name"))
        .or_else(|| secret_value(&account_obj, "nickname"))
        .or_else(|| secret_value(&account_obj, "label"));
    let email = get_str(&root, "email")
        .or_else(|| get_str(&account_obj, "email"))
        .or_else(|| get_str(&auth_obj, "email"));
    let access_token = secret_value(&auth_obj, "accessToken")
        .or_else(|| secret_value(&auth_obj, "access_token"))
        .or_else(|| secret_value(&root, "accessToken"))
        .or_else(|| secret_value(&root, "access_token"));
    let refresh_token = secret_value(&auth_obj, "refreshToken")
        .or_else(|| secret_value(&auth_obj, "refresh_token"))
        .or_else(|| secret_value(&root, "refreshToken"))
        .or_else(|| secret_value(&root, "refresh_token"));
    let token_type = get_str(&auth_obj, "tokenType")
        .or_else(|| get_str(&auth_obj, "token_type"))
        .unwrap_or_else(|| "Bearer".to_string());
    let domain = get_str(&root, "domain").or_else(|| get_str(&auth_obj, "domain"));
    let expires_at = parse_ts(root.get("expiresAt").or_else(|| auth_obj.get("expiresAt")));
    let refresh_expires_at = parse_ts(
        root.get("refreshExpiresAt")
            .or_else(|| auth_obj.get("refreshExpiresAt")),
    );

    access_token.as_ref()?;

    Some(json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "uid": uid,
        "nickname": nickname,
        "email": email,
        "variant": variant.as_str(),
        "enterpriseName": get_str(&root, "enterpriseName")
            .or_else(|| get_str(&root, "enterprise_name"))
            .or_else(|| get_str(&account_obj, "enterpriseName"))
            .or_else(|| get_str(&account_obj, "enterprise_name")),
        "enterpriseId": get_str(&root, "enterpriseId")
            .or_else(|| get_str(&root, "enterprise_id"))
            .or_else(|| get_str(&account_obj, "enterpriseId"))
            .or_else(|| get_str(&account_obj, "enterprise_id")),
        "access_token": access_token,
        "refresh_token": refresh_token,
        "token_type": token_type,
        "domain": domain,
        "expiresAt": expires_at,
        "refreshExpiresAt": refresh_expires_at,
        "auth_raw": root,
        "profile_raw": account_obj,
        "createdAt": now_ms(),
    }))
}

/// 字符串时间戳转 i64（数字原样保留，不做秒/毫秒换算）。
/// 对照 server.py `import_from_auth_file` 的 str→int 逻辑。
fn parse_ts(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().map(|f| f as i64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TempAuthDir(PathBuf);

    impl TempAuthDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "wb-switch-auth-file-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn auth_path(&self, variant: WbVariant) -> PathBuf {
            self.0.join(auth_file_path(variant).file_name().unwrap())
        }

        fn marker_path(&self, variant: WbVariant) -> PathBuf {
            // 独立指定官方文件名，避免测试与生产实现共享错误的后缀拼接规则。
            self.0.join(match variant {
                WbVariant::Cn => "workbuddy-desktop.info.logged-out",
                WbVariant::Ai => "workbuddy-desktop-ai.info.logged-out",
            })
        }
    }

    impl Drop for TempAuthDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn successful_auth_write_clears_only_target_logout_marker() {
        for variant in [WbVariant::Cn, WbVariant::Ai] {
            for token in [
                json!("test-access-token"),
                json!({"$wbEncrypted": 1, "envelope": {"v": 1, "wrapped": "test"}}),
            ] {
                let dir = TempAuthDir::new();
                let path = dir.auth_path(variant);
                let marker = dir.marker_path(variant);
                let other_variant = match variant {
                    WbVariant::Cn => WbVariant::Ai,
                    WbVariant::Ai => WbVariant::Cn,
                };
                let other_path = dir.auth_path(other_variant);
                let other_marker = dir.marker_path(other_variant);
                std::fs::write(&marker, "logged-out").unwrap();
                std::fs::write(&other_marker, "other-logout").unwrap();
                std::fs::write(&other_path, "other-session").unwrap();
                let account = json!({"uid": "target", "access_token": token});

                write_account_to_auth_file_at(&account, &path).unwrap();

                assert!(
                    !marker.exists(),
                    "WorkBuddy 会忽略带退出标记的认证文件，切换成功必须清理标记"
                );
                let written = read_auth_file_at(&path).unwrap();
                assert_eq!(written["auth"]["accessToken"], token);
                assert_eq!(written["account"]["uid"], "target");
                assert_eq!(
                    std::fs::read_to_string(other_marker).unwrap(),
                    "other-logout"
                );
                assert_eq!(
                    std::fs::read_to_string(other_path).unwrap(),
                    "other-session"
                );
            }
        }
    }

    #[test]
    fn auth_write_without_logout_marker_remains_idempotent() {
        let dir = TempAuthDir::new();
        let path = dir.auth_path(WbVariant::Cn);
        let account = json!({"uid": "target", "access_token": "test-access-token"});

        write_account_to_auth_file_at(&account, &path).unwrap();
        write_account_to_auth_file_at(&account, &path).unwrap();

        assert!(!dir.marker_path(WbVariant::Cn).exists());
        let written = read_auth_file_at(&path).unwrap();
        assert_eq!(written["auth"]["accessToken"], "test-access-token");
        assert_eq!(written["allAccounts"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn write_account_replaces_mixed_accounts_with_single_target_session() {
        let dir = TempAuthDir::new();
        let path = dir.auth_path(WbVariant::Cn);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{
                "account": {"uid": "old", "lastLogin": true},
                "auth": {"accessToken": "old-at"},
                "accounts": [{"uid": "old", "lastLogin": true}],
                "allAccounts": [{"uid": "old", "lastLogin": true}, {"uid": "other", "lastLogin": true}],
                "sessionState": "should-not-exist"
            }"#,
        )
        .unwrap();
        let account = json!({
            "uid": "target",
            "nickname": "目标",
            "access_token": "new-at",
            "refresh_token": "new-rt",
            "domain": "www.codebuddy.cn"
        });
        write_account_to_auth_file_at(&account, &path).unwrap();
        let written = read_auth_file_at(&path).unwrap();
        assert_eq!(written["account"]["uid"], "target");
        assert_eq!(written["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(written["allAccounts"].as_array().unwrap().len(), 1);
        assert_eq!(written["allAccounts"][0]["uid"], "target");
        assert_eq!(written["allAccounts"][0]["lastLogin"], true);
        assert!(written.get("sessionState").is_none());
        assert!(written["auth"].get("sessionState").is_none());
    }

    #[test]
    fn failed_auth_write_preserves_logout_marker() {
        let dir = TempAuthDir::new();
        let path = dir.auth_path(WbVariant::Cn);
        let marker = dir.marker_path(WbVariant::Cn);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), "existing-data").unwrap();
        std::fs::write(&marker, "logged-out").unwrap();
        let account = json!({"uid": "target", "access_token": "test-access-token"});

        assert!(write_account_to_auth_file_at(&account, &path).is_err());

        assert_eq!(std::fs::read_to_string(marker).unwrap(), "logged-out");
        assert_eq!(
            std::fs::read_to_string(path.join("keep")).unwrap(),
            "existing-data"
        );
    }

    #[test]
    fn failed_logout_marker_removal_is_not_reported_as_success() {
        let dir = TempAuthDir::new();
        let path = dir.auth_path(WbVariant::Cn);
        let marker = dir.marker_path(WbVariant::Cn);
        // 用同名非空目录模拟无法 remove_file 的标记，不依赖平台权限行为。
        std::fs::create_dir(&marker).unwrap();
        std::fs::write(marker.join("keep"), "existing-data").unwrap();
        let account = json!({"uid": "target", "access_token": "test-access-token"});

        let error = write_account_to_auth_file_at(&account, &path).unwrap_err();

        assert!(
            error.contains("退出标记"),
            "错误应说明未清理退出标记：{error}"
        );
        assert!(marker.exists());
        assert_eq!(
            read_auth_file_at(&path).unwrap()["account"]["uid"],
            "target"
        );
    }

    #[test]
    fn auth_file_path_is_expected_location() {
        let p = auth_file_path(WbVariant::Cn);
        let s = p.to_string_lossy();
        assert!(
            s.contains("CodeBuddyExtension"),
            "路径应包含 CodeBuddyExtension: {s}"
        );
        assert!(
            s.ends_with("workbuddy-desktop.info"),
            "文件名应为 workbuddy-desktop.info: {s}"
        );

        // 国际版：同目录、不同文件
        let ai = auth_file_path(WbVariant::Ai);
        assert_eq!(ai.parent(), p.parent());
        assert!(ai.to_string_lossy().ends_with("workbuddy-desktop-ai.info"));
    }

    #[test]
    fn backup_file_name_is_distinguishable_per_variant() {
        let ts = "2026-09-15T00-00-00Z";
        assert_eq!(
            WbVariant::Cn.backup_file_name(ts),
            "workbuddy-desktop.2026-09-15T00-00-00Z.info"
        );
        assert_eq!(
            WbVariant::Ai.backup_file_name(ts),
            "workbuddy-desktop-ai.2026-09-15T00-00-00Z.info"
        );
    }

    #[test]
    fn import_from_auth_file_extracts_fields() {
        let root = json!({
            "account": {"uid": "u-1", "nickname": "小明", "email": "a@b.c"},
            "auth": {
                "accessToken": "AT-1",
                "refreshToken": "RT-1",
                "tokenType": "Bearer",
                "domain": "www.codebuddy.cn",
                "expiresAt": "1791912333558",
            },
            "domain": "www.codebuddy.cn",
        });
        // import_from_auth_file 从真实认证文件读取，此处直接测 parse_ts 与字段提取逻辑
        assert_eq!(parse_ts(root["auth"].get("expiresAt")), Some(1791912333558));
        assert_eq!(parse_ts(root["auth"].get("refreshToken")), None);
        assert_eq!(parse_ts(Some(&json!("1786728333"))), Some(1786728333));
    }

    #[test]
    fn import_without_email_does_not_synthesize_one() {
        let account = imported_account_from_root(
            json!({
                "account": {"uid": "u-1", "nickname": "同名用户"},
                "auth": {"accessToken": "test-token"}
            }),
            WbVariant::Cn,
        )
        .expect("auth payload should import");

        assert_eq!(account["uid"], "u-1");
        assert_eq!(account["nickname"], "同名用户");
        assert!(account["email"].is_null());
        assert_eq!(account["variant"], "cn");
    }

    /// 回归：`"accessToken": ""`（含纯空白）的登录态必须判为「没有 token」。
    /// 修复前 `secret_value` 对空串返回 `Some("")`，`imported_account_from_root` 里
    /// `access_token.is_none()` 的检查拦不住，导入会落库一条空凭据账号；
    /// `/api/import-local` 也因此不再返回 400「未读取到本地 WorkBuddy 登录信息」。
    #[test]
    fn blank_access_token_is_not_imported() {
        for blank in ["", "   ", "\t\n"] {
            let imported = imported_account_from_root(
                json!({
                    "account": {"uid": "u-1", "nickname": "小明"},
                    "auth": {"accessToken": blank, "refreshToken": "RT-1"}
                }),
                WbVariant::Cn,
            );
            assert!(imported.is_none(), "空 accessToken（{blank:?}）不得被导入");
        }

        // 加密信封不受影响：仍原样保留，切换写回依赖它。
        let envelope = json!({"$wbEncrypted": 1, "envelope": "enc"});
        let imported = imported_account_from_root(
            json!({
                "account": {"uid": "u-1"},
                "auth": {"accessToken": envelope.clone()}
            }),
            WbVariant::Cn,
        )
        .expect("加密信封 accessToken 必须可导入");
        assert_eq!(imported["access_token"], envelope);
    }

    #[test]
    fn imported_account_records_source_variant() {
        let account = imported_account_from_root(
            json!({
                "account": {"uid": "u-ai"},
                "auth": {"accessToken": "at-ai", "domain": "www.workbuddy.ai"}
            }),
            WbVariant::Ai,
        )
        .expect("auth payload should import");

        assert_eq!(account["variant"], "ai");
        assert_eq!(
            crate::modules::account::variant_of(&account),
            WbVariant::Ai,
            "导入账号自带档位，无需依赖域名兜底"
        );
    }

    fn fake_jwt(claims: serde_json::Value) -> String {
        use base64::Engine as _;
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"{\"alg\":\"none\"}");
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn build_auth_obj_does_not_leak_stale_session_or_expiry_from_auth_raw() {
        let now_sec = now_ms() / 1000;
        let at = fake_jwt(json!({"exp": now_sec + 100_000, "session_state": "NEW_SESSION"}));
        let rt = fake_jwt(json!({"exp": now_sec + 200_000, "typ": "Offline"}));
        let acc = json!({
            "uid": "u1",
            "access_token": at,
            "refresh_token": rt,
            "expiresAt": (now_sec + 100_000) * 1000,
            "refreshExpiresAt": (now_sec + 200_000) * 1000,
            // auth_raw 里故意塞入旧会话 id、旧剩余秒数，验证不会被带进去
            "auth_raw": {
                "sessionState": "OLD_SESSION_SHOULD_BE_IGNORED",
                "expiresIn": 5,
                "refreshExpiresIn": 9,
            }
        });
        let built = build_auth_obj(&acc);
        assert!(built.get("sessionState").is_none());
        assert!(built.get("session_state").is_none());
        assert!(built.get("notBeforePolicy").is_none());
        assert_eq!(built["scope"], "openid profile offline_access");
        assert!(built["expiresIn"].as_i64().unwrap() > 90_000);
        assert!(built["refreshExpiresIn"].as_i64().unwrap() > 190_000);
        assert_eq!(built["refreshExpiresAt"], (now_sec + 200_000) * 1000);
        assert_eq!(built["accessToken"], at);
    }

    #[test]
    fn sync_refreshed_to_path_only_updates_matching_active_uid_without_marker() {
        let dir = TempAuthDir::new();
        let path = dir.auth_path(WbVariant::Cn);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "account": {"uid": "u-active", "nickname": "active"},
                "auth": {"accessToken": "OLD_AT", "refreshToken": "OLD_RT"},
            }))
            .unwrap(),
        )
        .unwrap();

        // 1. 非当前登录账号：不动 .info
        assert!(!sync_refreshed_to_path(
            &json!({"uid": "u-other", "access_token": "A", "refresh_token": "R"}),
            &path
        ));
        // 2. 当前登录账号：写入新 token，保留 account 原字段
        assert!(sync_refreshed_to_path(
            &json!({"uid": "u-active", "access_token": "NEW_AT", "refresh_token": "NEW_RT", "expiresAt": now_ms() + 100000}),
            &path
        ));
        let written = read_auth_file_at(&path).unwrap();
        assert_eq!(written["auth"]["accessToken"], "NEW_AT");
        assert_eq!(written["auth"]["refreshToken"], "NEW_RT");
        assert_eq!(written["account"]["nickname"], "active");

        // 3. 存在退出标记（用户主动登出）：即使账号相同也不复活
        std::fs::write(logout_marker_path(&path), "marker").unwrap();
        assert!(!sync_refreshed_to_path(
            &json!({"uid": "u-active", "access_token": "A2", "refresh_token": "R2"}),
            &path
        ));
        assert_eq!(
            read_auth_file_at(&path).unwrap()["auth"]["accessToken"],
            "NEW_AT"
        );
    }

    #[test]
    fn web_platform_session_is_detected_from_jwt_claims() {
        use base64::Engine as _;
        let enc = |v: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
        let make = |payload: Value| format!("{}.{}.sig", enc(json!({"alg": "none"})), enc(payload));
        let web = make(json!({"platform": "web", "sub": "u1"}));
        let scan = make(json!({"sub": "u1"}));
        assert!(is_web_platform_session(&json!({"access_token": web})));
        assert!(!is_web_platform_session(&json!({"access_token": scan})));
        assert!(!is_web_platform_session(
            &json!({"access_token": "not-a-jwt"})
        ));
    }
}
