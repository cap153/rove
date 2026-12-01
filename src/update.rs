//! 检查 GitHub 上有没有新版本（只查正式版，不看 RC / 预览版）。
//!
//! 只做「发现 → 提示 → 点开浏览器」这一档：不下载、不替换、不重试。
//! 调用方负责放到后台线程里跑（这里的函数是阻塞的），失败静默。
//!
//! 网络走 WinHTTP（系统代理自动生效，不引第三方 HTTP 库），请求：
//! `GET https://api.github.com/repos/cap153/rove/releases`。

use std::ffi::c_void;

use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

/// 仓库坐标（改仓库名时只动这里）。
const OWNER_REPO: &str = "cap153/rove";
/// 超时（毫秒）：连上/发/收都用 5 秒，失败就算了 —— 后台静默，不值得等待。
const TIMEOUT_MS: i32 = 5_000;

/// 新版本信息。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Release {
    /// 去掉 `v` 前缀的版本号，例如 `0.1.6`。
    pub version: String,
    /// Release 网页地址（点「打开发布页」用）。
    pub url: String,
    /// Release 正文解析出来的条目（关于页直接画在「新版本更新内容」下面）。
    pub items: Vec<crate::about::Item>,
}

/// Release 正文最多展示多少条：GitHub 上那份正文可能夹着安装说明，画太长没意义。
const MAX_ITEMS: usize = 40;

/// 缓存文件：和 `config.json` 同目录的 `update.json`。
///
/// 为什么要落盘：主窗口关掉后会话被销毁，内存里的「发现新版本」跟着没了，
/// 再点托盘就是一份全新的 App。写在这里，下次建会话时读回来。
fn cache_path() -> Option<std::path::PathBuf> {
    let dir = crate::config::Config::config_path()?.parent()?.to_path_buf();
    Some(dir.join("update.json"))
}

/// 把查到的新版本写进缓存（失败只记日志：提示丢了不影响主流程）。
pub fn save_cached(release: &Release) {
    let Some(path) = cache_path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string_pretty(release) {
        Ok(text) => {
            if let Err(err) = std::fs::write(&path, text) {
                crate::logln!("[update] 写缓存失败：{err}");
            }
        }
        Err(err) => crate::logln!("[update] 序列化缓存失败：{err}"),
    }
}

/// 读回缓存；文件不存在 / 坏了都当没有。
pub fn load_cached() -> Option<Release> {
    let path = cache_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 删掉缓存（已是最新、或者缓存的版本已经不新了）。
pub fn clear_cached() {
    if let Some(path) = cache_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// `version` 比 `current` 新吗（缓存的版本还值不值得提示）。
pub fn is_newer(version: &str, current: &str) -> bool {
    compare_versions(version, current) == std::cmp::Ordering::Greater
}

/// 查一次。`Ok(None)` = 已是最新（或没有正式版发布）；`Err` = 网络/解析失败。
pub fn check() -> Result<Option<Release>, String> {
    let body = get(&format!("/repos/{OWNER_REPO}/releases?per_page=20"))?;
    newest_than(&body, crate::about::VERSION)
}

/// 从 GitHub 的 releases JSON 里挑出「比当前版本新的最新正式版」。
///
/// 单独拆出来是为了能脱离网络做单元测试。
fn newest_than(json: &str, current: &str) -> Result<Option<Release>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("解析 Release 列表失败：{err}"))?;
    let list = value.as_array().ok_or("Release 列表不是数组")?;
    let mut best: Option<Release> = None;
    for item in list {
        // 草稿和预览版一律跳过（用户只要正式版）。
        if item["draft"].as_bool().unwrap_or(false) || item["prerelease"].as_bool().unwrap_or(false) {
            continue;
        }
        let Some(tag) = item["tag_name"].as_str() else { continue };
        let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
        if !is_version(&version) {
            continue;
        }
        // 只有比当前版本新才考虑。
        if compare_versions(&version, current) != std::cmp::Ordering::Greater {
            continue;
        }
        let url = item["html_url"].as_str().unwrap_or_default().to_string();
        match &best {
            Some(existing) if compare_versions(&version, &existing.version) != std::cmp::Ordering::Greater => {}
            _ => {
                // 正文和 `docs/releases/<版本>.md` 是同一种极简 markdown，直接用
                // 同一套解析（`[修复]` 之类的标签也照样出徽章）。
                let mut items = crate::about::parse(item["body"].as_str().unwrap_or_default());
                items.truncate(MAX_ITEMS);
                best = Some(Release { version, url, items });
            }
        }
    }
    Ok(best)
}

/// 版本号 `X.Y.Z` 或 `X.Y.Z-预发布`（与 `build.rs` 的规则保持一致）。
fn is_version(text: &str) -> bool {
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let core_ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let pre_ok = pre.is_none_or(|p| {
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    });
    core_ok && pre_ok
}

/// 版本比较：先比 `X.Y.Z`，正式版大于同号预览版，`rc.2` 大于 `rc.1`。
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn core(v: &str) -> Vec<u32> {
        v.split('-')
            .next()
            .unwrap_or(v)
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    }
    fn pre(v: &str) -> Option<String> {
        v.split_once('-').map(|(_, pre)| pre.to_string())
    }
    match core(a).cmp(&core(b)) {
        std::cmp::Ordering::Equal => {}
        other => return other,
    }
    match (pre(a), pre(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a), Some(b)) => {
            let segments = |v: &str| -> Vec<String> { v.split('.').map(str::to_string).collect() };
            let (a, b) = (segments(&a), segments(&b));
            for (x, y) in a.iter().zip(b.iter()) {
                let ord = match (x.parse::<u32>(), y.parse::<u32>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    _ => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

/// 一次 HTTPS GET，返回响应体。非 200 算失败（GitHub 限流是 403/429）。
fn get(path: &str) -> Result<String, String> {
    let agent = wide(&format!("Rove/{}", crate::about::VERSION));
    let host = wide("api.github.com");
    let object = wide(path);
    let verb = wide("GET");
    let headers = wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");

    unsafe {
        let session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen 失败".into());
        }
        let _ = WinHttpSetTimeouts(session, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);
        let connect = WinHttpConnect(session, host.as_ptr(), 443, 0);
        if connect.is_null() {
            WinHttpCloseHandle(session);
            return Err("WinHttpConnect 失败".into());
        }
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            object.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest 失败".into());
        }
        let result = (|| -> Result<String, String> {
            // GitHub 要求带 User-Agent（上面的 agent 已经带了），Accept 指定 v3 JSON。
            if WinHttpSendRequest(
                request,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                std::ptr::null(),
                0,
                0,
                0,
            ) == 0
            {
                return Err("WinHttpSendRequest 失败".into());
            }
            if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
                return Err("WinHttpReceiveResponse 失败".into());
            }
            let mut status: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            let ok: BOOL = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
            );
            if ok == 0 {
                return Err("读不到 HTTP 状态码".into());
            }
            if status != 200 {
                return Err(format!("GitHub 返回 HTTP {status}"));
            }
            let mut body: Vec<u8> = Vec::new();
            loop {
                let mut chunk = [0u8; 4096];
                let mut read: u32 = 0;
                if WinHttpReadData(
                    request,
                    chunk.as_mut_ptr() as *mut c_void,
                    chunk.len() as u32,
                    &mut read,
                ) == 0
                {
                    return Err("WinHttpReadData 失败".into());
                }
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                // 正常响应几十 KB，给个硬上限防止内存被灌爆。
                if body.len() > 4 * 1024 * 1024 {
                    return Err("响应过大".into());
                }
            }
            String::from_utf8(body).map_err(|_| "响应不是 UTF-8".into())
        })();
        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);
        result
    }
}

/// `&str` → UTF-16 + NUL（Win32 的 PCWSTR）。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(entries: &str) -> String {
        format!("[{entries}]")
    }

    #[test]
    fn picks_newer_stable_release() {
        let body = json(
            r#"{"tag_name":"v0.1.7","prerelease":false,"draft":false,"html_url":"u",
                "body":"- [修复] 回收站白屏\n- 顺手提速\n\n安装说明：解压即用"}"#,
        );
        let found = newest_than(&body, "0.1.5").unwrap().unwrap();
        let texts: Vec<&str> = found.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, ["回收站白屏", "顺手提速", "安装说明：解压即用"]);
        assert_eq!(found.items[0].tag, Some(crate::about::Tag::Fixed));
        assert_eq!(found.items[1].tag, None);
    }

    #[test]
    fn ignores_prerelease_draft_and_older() {
        let body = json(
            r#"{"tag_name":"v0.2.0-rc.1","prerelease":true,"draft":false,"html_url":"u1"},
               {"tag_name":"v0.1.9","prerelease":false,"draft":true,"html_url":"u2"},
               {"tag_name":"v0.1.5","prerelease":false,"draft":false,"html_url":"u3"}"#,
        );
        assert!(newest_than(&body, "0.1.5").unwrap().is_none());
    }

    #[test]
    fn release_beats_same_number_prerelease() {
        // 当前是 0.1.6-rc.2，远端 0.1.6 正式版应该算更新。
        let body = json(r#"{"tag_name":"v0.1.6","prerelease":false,"draft":false,"html_url":"u"}"#);
        let found = newest_than(&body, "0.1.6-rc.2").unwrap().unwrap();
        assert_eq!(found.version, "0.1.6");
    }

    /// 缓存落盘靠 serde：字段（含行内链接分段、表格单元格）必须原样回来，
    /// 否则从托盘重开时关于页的更新内容会缺段或丢链接。
    #[test]
    fn release_cache_round_trip() {
        let release = Release {
            version: "0.1.6".into(),
            url: "https://example/x".into(),
            items: crate::about::parse(
                "- [新功能] 支持 `PeaZip` 与 [rove.exe](https://example/rove.exe)\n\
                 | 项 | 说明 |\n| --- | --- |\n| A | B |",
            ),
        };
        let text = serde_json::to_string(&release).unwrap();
        let back: Release = serde_json::from_str(&text).unwrap();
        assert_eq!(back.version, release.version);
        assert_eq!(back.url, release.url);
        assert_eq!(back.items.len(), release.items.len());
        for (a, b) in back.items.iter().zip(release.items.iter()) {
            assert_eq!(a.text, b.text);
            assert_eq!(a.segments.len(), b.segments.len());
            assert_eq!(a.cells.len(), b.cells.len());
        }
        // 缓存的版本比当前新才提示。
        assert!(is_newer("0.1.6", "0.1.5"));
        assert!(!is_newer("0.1.5", "0.1.5"));
        assert!(!is_newer("0.1.5", "0.1.6"));
    }

    #[test]
    fn version_rules_match_build_script() {
        assert!(is_version("0.1.6"));
        assert!(is_version("0.1.6-rc.1"));
        assert!(!is_version("0.1"));
        assert!(!is_version("v0.1.6"));
        assert_eq!(compare_versions("0.1.10", "0.1.9"), std::cmp::Ordering::Greater);
        assert_eq!(compare_versions("0.1.6-rc.2", "0.1.6-rc.10"), std::cmp::Ordering::Less);
        assert_eq!(compare_versions("0.1.6", "0.1.6-rc.1"), std::cmp::Ordering::Greater);
    }
}
