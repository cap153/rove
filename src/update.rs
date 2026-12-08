//! 检查 GitHub 上有没有新版本，并下载对应的 exe。
//!
//! **只认被标成 Latest 的那一份**（`GET /repos/{owner}/{repo}/releases/latest`）：
//! 发布工作流是「先编译、编译完再上传 exe」，编译期间那个 Release 已经存在但
//! 一个资产都没有 —— 按「谁版本号大谁算新」去查，那几分钟里就会查到一份下不了
//! 的新版本。Latest 是人工（或者发布脚本）等资产齐了才指过去的，用它当「发布
//! 完成」的信号，顺带也过滤掉草稿和预览版。
//!
//! 这里只管「查」和「下」：替换由调用方在下完之后做（可能是自动、也可能是用户
//! 点了「立即重启」）。调用方负责放到后台线程里跑（这里的函数是阻塞的），
//! 失败由调用方决定要不要重试。
//!
//! 下载**只校验长度**（GitHub 报的字节数要和新文件一致），不做签名验证：发布
//! 物没有签名链可验，而 TLS 已经挡住了传输途中的篡改。这一条写在这里是免得
//! 以后有人以为漏了 —— 真要挡住「发布资产被人换掉」，需要先给自己买代码签名
//! 证书（届时用 `WinVerifyTrust` 校验指纹即可）。
//!
//! 网络走 WinHTTP（系统代理自动生效，不引第三方 HTTP 库），请求：
//! `GET https://api.github.com/repos/cap153/rove/releases`。

use std::ffi::c_void;

use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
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
    /// 这个构建该下的那个 exe 的地址（`assets[].browser_download_url`）。
    ///
    /// 老缓存里没有这个字段（`default`），当作「只能去发布页手动下」处理。
    #[serde(default)]
    pub asset_url: String,
    /// 那个文件的字节数（下载完成后核对长度用；0 = 不知道）。
    #[serde(default)]
    pub asset_size: u64,
}

/// 该下哪个资产：发布页上两个 exe 名字不同（见 `.github/workflows/release.yml`）。
///
/// `rove.exe` = Skia 渲染构建，`rove_.exe` = femtovg 渲染构建。下错也不会崩
/// （两种渲染后端都能跑），但用户的界面观感会变，所以必须按编译时的后端挑。
fn asset_name() -> &'static str {
    if cfg!(feature = "skia") {
        "rove.exe"
    } else {
        "rove_.exe"
    }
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

/// 查一次。`Ok(None)` = 已是最新（或没有标记 Latest 的发布）；`Err` = 网络/解析失败。
pub fn check() -> Result<Option<Release>, String> {
    let (status, body) = get(&format!("/repos/{OWNER_REPO}/releases/latest"))?;
    // 仓库一个正式发布都没有时，这个地址返回 404。
    if status == 404 {
        return Ok(None);
    }
    if status != 200 {
        return Err(format!("GitHub 返回 HTTP {status}"));
    }
    latest_than(&body, crate::about::VERSION)
}

/// 解析 `/releases/latest` 的响应，判断它值不值得提示 + 有没有可下的文件。
///
/// 单独拆出来是为了能脱离网络做单元测试。
fn latest_than(json: &str, current: &str) -> Result<Option<Release>, String> {
    let item: serde_json::Value =
        serde_json::from_str(json).map_err(|err| format!("解析 Release 失败：{err}"))?;
    Ok(release_of(&item, current))
}

/// 这一份发布值不值得提示：比当前新、是正式发布、而且**资产已经上传**。
fn release_of(item: &serde_json::Value, current: &str) -> Option<Release> {
    // 草稿和预览版一律跳过（用户只要正式版）。
    if item["draft"].as_bool().unwrap_or(false) || item["prerelease"].as_bool().unwrap_or(false) {
        return None;
    }
    let tag = item["tag_name"].as_str()?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_string();
    if !is_version(&version) {
        return None;
    }
    // 只有比当前版本新才考虑。
    if compare_versions(&version, current) != std::cmp::Ordering::Greater {
        return None;
    }
    // 没有本构建对应的那个文件就当没发：发布脚本是先上传资产再指 Latest，
    // 万一顺序反了，这里也不至于提示一个下不了的版本。
    let (asset_url, asset_size) = matching_asset(item)?;
    // 正文和 `docs/releases/<版本>.md` 是同一种极简 markdown，直接用
    // 同一套解析（`[修复]` 之类的标签也照样出徽章）。
    let mut items = crate::about::parse(item["body"].as_str().unwrap_or_default());
    items.truncate(MAX_ITEMS);
    Some(Release {
        version,
        url: item["html_url"].as_str().unwrap_or_default().to_string(),
        items,
        asset_url,
        asset_size,
    })
}

/// 找出本构建该下的那个资产（两种渲染后端在发布页上是两个名字）。
fn matching_asset(item: &serde_json::Value) -> Option<(String, u64)> {
    let want = asset_name();
    let list = item["assets"].as_array()?;
    let asset = list.iter().find(|a| a["name"].as_str() == Some(want))?;
    let url = asset["browser_download_url"].as_str()?.to_string();
    if url.is_empty() {
        return None;
    }
    Some((url, asset["size"].as_u64().unwrap_or(0)))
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

/// 一次 HTTPS GET，返回状态码和响应体。
///
/// 状态码交给调用方判断：`/releases/latest` 在「一个正式发布都没有」时是 404，
/// 那是正常情况而不是错误；限流则是 403/429。
fn get(path: &str) -> Result<(u16, String), String> {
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
        let result = (|| -> Result<(u16, String), String> {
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
            let text = String::from_utf8(body).map_err(|_| "响应不是 UTF-8".to_string())?;
            Ok((status as u16, text))
        })();
        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);
        result
    }
}

/// 下载上限：exe 一百多 MB 顶天了，再多必是出了问题。
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
/// 下载时读数据的超时（毫秒）：比查询宽松，几十 MB 走慢网络也要给足时间。
const READ_TIMEOUT_MS: i32 = 60_000;

/// 把 `https://host/path` 拆成主机名和路径（其它协议一律不认）。
fn split_url(url: &str) -> Result<(String, String), String> {
    let rest = url.strip_prefix("https://").ok_or("下载地址不是 https")?;
    let (host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return Err("下载地址没有主机名".into());
    }
    Ok((host.to_string(), path.to_string()))
}

/// 把 `url` 下载到 `dest`，`on_progress(已写字节, 总字节)` 每读一块调一次
/// （总字节 `0` = 服务端没报长度）。
///
/// 先写 `<dest>.part`，字节数对上才改名 —— 半截文件永远不会被当成下载完成。
/// 重定向不用管：WinHTTP 默认策略就是「https 之间跟随、降级到 http 拒绝」，
/// GitHub 的发布资产正是跳一次 https。
pub fn download(
    url: &str,
    dest: &std::path::Path,
    on_progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    let (host, path) = split_url(url)?;
    let agent = wide(&format!("Rove/{}", crate::about::VERSION));
    let host_w = wide(&host);
    let path_w = wide(&path);
    let verb = wide("GET");
    let part = dest.with_extension("part");
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("建下载目录失败：{err}"))?;
    }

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
        let _ = WinHttpSetTimeouts(session, TIMEOUT_MS, TIMEOUT_MS, READ_TIMEOUT_MS, READ_TIMEOUT_MS);
        let connect = WinHttpConnect(session, host_w.as_ptr(), 443, 0);
        if connect.is_null() {
            WinHttpCloseHandle(session);
            return Err("WinHttpConnect 失败".into());
        }
        let request = WinHttpOpenRequest(
            connect,
            verb.as_ptr(),
            path_w.as_ptr(),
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
        let result = (|| -> Result<(), String> {
            if WinHttpSendRequest(
                request,
                std::ptr::null(),
                0,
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
            if WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err("读不到 HTTP 状态码".into());
            }
            if status != 200 {
                return Err(format!("下载返回 HTTP {status}"));
            }
            // 长度拿不到就按 0 处理（进度条只显示已下字节数）。
            let mut total: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut total as *mut u32 as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
            );
            let total = total as u64;

            let mut done: u64 = 0;
            {
                use std::io::Write;
                let file = std::fs::File::create(&part)
                    .map_err(|err| format!("建下载文件失败：{err}"))?;
                let mut file = std::io::BufWriter::new(file);
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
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
                    file.write_all(&chunk[..read as usize])
                        .map_err(|err| format!("写下载文件失败：{err}"))?;
                    done += read as u64;
                    if done > MAX_DOWNLOAD {
                        return Err("下载内容过大".into());
                    }
                    on_progress(done, total);
                }
                // 必须先关文件再改名：Windows 上打开着的文件不能改名。
                file.flush().map_err(|err| format!("写下载文件失败：{err}"))?;
            }
            if total > 0 && done != total {
                let _ = std::fs::remove_file(&part);
                return Err(format!("下载不完整（{done}/{total} 字节）"));
            }
            std::fs::rename(&part, dest).map_err(|err| format!("保存下载文件失败：{err}"))?;
            Ok(())
        })();
        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);
        // 没下成就不留半截文件（否则 `update\` 里会攒下 .part，只能等下次启动扫掉）。
        if result.is_err() {
            let _ = std::fs::remove_file(&part);
        }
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

    /// 两个 exe 的资产片段：`/releases/latest` 的响应里必须是齐的，否则按「没发」算。
    const ASSETS: &str = r#""assets":[
        {"name":"rove.exe","size":111,"browser_download_url":"https://x/rove.exe"},
        {"name":"rove_.exe","size":222,"browser_download_url":"https://x/rove_.exe"}]"#;

    fn release(tag: &str, extra: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","prerelease":false,"draft":false,"html_url":"u",{ASSETS}{extra}}}"#)
    }

    #[test]
    fn picks_newer_stable_release() {
        let body = release(
            "v0.1.7",
            r#","body":"- [修复] 回收站白屏\n- 顺手提速\n\n安装说明：解压即用""#,
        );
        let found = latest_than(&body, "0.1.5").unwrap().unwrap();
        let texts: Vec<&str> = found.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(texts, ["回收站白屏", "顺手提速", "安装说明：解压即用"]);
        assert_eq!(found.items[0].tag, Some(crate::about::Tag::Fixed));
        assert_eq!(found.items[1].tag, None);
    }

    #[test]
    fn picks_the_asset_this_build_runs() {
        // 发布页上两个 exe 名字不同：只有和本构建对应的那个才是要下的。
        let found = latest_than(&release("v0.1.7", ""), "0.1.5").unwrap().unwrap();
        if cfg!(feature = "skia") {
            assert_eq!(found.asset_url, "https://x/rove.exe");
            assert_eq!(found.asset_size, 111);
        } else {
            assert_eq!(found.asset_url, "https://x/rove_.exe");
            assert_eq!(found.asset_size, 222);
        }
    }

    /// 发布脚本先上传资产、再指 Latest；万一顺序反了，也不该提示一个下不了的版本。
    #[test]
    fn release_without_assets_is_not_an_update() {
        let body = r#"{"tag_name":"v0.2.0","prerelease":false,"draft":false,"html_url":"u","assets":[]}"#;
        assert!(latest_than(body, "0.1.9").unwrap().is_none());
        // 只有别的渲染后端那一个也不算。
        let body = r#"{"tag_name":"v0.2.0","prerelease":false,"draft":false,"html_url":"u",
            "assets":[{"name":"other.exe","size":1,"browser_download_url":"https://x/o.exe"}]}"#;
        assert!(latest_than(body, "0.1.9").unwrap().is_none());
    }

    #[test]
    fn ignores_prerelease_draft_and_older() {
        let rc = r#"{"tag_name":"v0.2.0-rc.1","prerelease":true,"draft":false,"html_url":"u","assets":[
            {"name":"rove.exe","size":1,"browser_download_url":"https://x/a"}]}"#;
        assert!(latest_than(rc, "0.1.9").unwrap().is_none());
        let draft = r#"{"tag_name":"v0.2.0","prerelease":false,"draft":true,"html_url":"u","assets":[
            {"name":"rove.exe","size":1,"browser_download_url":"https://x/a"}]}"#;
        assert!(latest_than(draft, "0.1.9").unwrap().is_none());
        // 和当前同版本：不提示。
        assert!(latest_than(&release("v0.1.9", ""), "0.1.9").unwrap().is_none());
    }

    #[test]
    fn release_beats_same_number_prerelease() {
        // 当前是 0.1.6-rc.2，远端 0.1.6 正式版应该算更新。
        let found = latest_than(&release("v0.1.6", ""), "0.1.6-rc.2").unwrap().unwrap();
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
            asset_url: "https://example/rove.exe".into(),
            asset_size: 1234,
        };
        let text = serde_json::to_string(&release).unwrap();
        let back: Release = serde_json::from_str(&text).unwrap();
        assert_eq!(back.version, release.version);
        assert_eq!(back.url, release.url);
        assert_eq!(back.asset_url, release.asset_url);
        assert_eq!(back.asset_size, release.asset_size);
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
