//! Read the installed application's OAuth client configuration, never user credentials.
use crate::platform::PlatformAdapter;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

// Deliberately no Debug/Serialize: client configuration is not UI/log output.
#[derive(Clone)]
pub struct Clients {
    pub ids: Vec<String>,
    pub secrets: Vec<String>,
}
impl Clients {
    pub fn primary(&self) -> Result<&str, String> {
        self.ids
            .iter()
            .find(|s| s.starts_with("1071006060591-"))
            .or_else(|| self.ids.first())
            .map(String::as_str)
            .ok_or_else(|| {
                "安装的 Antigravity 中没有可识别的 OAuth 客户端配置，请更新官方客户端。".into()
            })
    }
}
pub fn server_candidates(executable: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if executable.is_dir() {
        roots.push(executable.to_path_buf());
    }
    roots.extend(
        executable
            .ancestors()
            .skip(1)
            .take(4)
            .map(Path::to_path_buf),
    );
    let mut candidates = Vec::new();
    for root in roots {
        for bin in [
            "resources/bin",
            "Contents/Resources/bin",
            "Resources/bin",
            "bin",
        ] {
            for name in [
                "language_server.exe",
                "language_server_macos_arm",
                "language_server_macos_arm64",
                "language_server_macos_x64",
                "language_server",
            ] {
                candidates.push(root.join(bin).join(name));
            }
        }
    }
    candidates
}
pub fn discover(platform: &dyn PlatformAdapter) -> Result<PathBuf, String> {
    let install = platform
        .discover_client(&["Antigravity", "antigravity"])
        .map_err(|e| e.to_string())?
        .ok_or("未找到 Antigravity 安装；请先安装并启动一次官方客户端。")?;
    server_candidates(&install.executable)
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| "未找到当前 Antigravity 后台语言服务；请更新官方客户端后重试。".into())
}
fn token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}
fn scan(data: &[u8], ids: &mut BTreeSet<String>, secrets: &mut BTreeSet<String>) {
    let suffix = b".apps.googleusercontent.com";
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(b"GOCSPX-")
            && data.len() >= i + 35
            && data[i + 7..i + 35].iter().all(|b| token_byte(*b))
        {
            secrets.insert(String::from_utf8_lossy(&data[i..i + 35]).into());
        }
        if data[i].is_ascii_digit() {
            let start = i;
            while i < data.len() && data[i].is_ascii_digit() {
                i += 1;
            }
            if i - start >= 6 && data.get(i) == Some(&b'-') {
                let mut end = i + 1;
                while end < data.len() && end - start <= 256 && token_byte(data[end]) {
                    end += 1;
                }
                if end > i + 1 && data[end..].starts_with(suffix) {
                    ids.insert(String::from_utf8_lossy(&data[start..end + suffix.len()]).into());
                }
            }
        } else {
            i += 1;
        }
    }
}
pub fn clients_from_reader(mut reader: impl Read) -> Result<Clients, String> {
    let mut ids = BTreeSet::new();
    let mut secrets = BTreeSet::new();
    let mut carry = Vec::new();
    let mut block = [0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut block)
            .map_err(|_| "无法读取已安装的客户端配置")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > 1024 * 1024 * 1024 {
            return Err("客户端文件超过支持的扫描大小".into());
        }
        carry.extend_from_slice(&block[..n]);
        scan(&carry, &mut ids, &mut secrets);
        if ids.len() > 64 || secrets.len() > 64 {
            return Err("客户端 OAuth 配置数量异常".into());
        }
        if carry.len() > 512 {
            carry.drain(..carry.len() - 512);
        }
    }
    Ok(Clients {
        ids: ids.into_iter().collect(),
        secrets: secrets.into_iter().collect(),
    })
}
pub fn clients(server: &Path) -> Result<Clients, String> {
    let mut sources = vec![server.to_path_buf()];
    for parent in server.ancestors().skip(1).take(7) {
        let path = parent.join("out/main.js");
        if path.is_file() {
            sources.push(path);
            break;
        }
    }
    type Stamp = Vec<(PathBuf, u64, Option<std::time::SystemTime>)>;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(Stamp, Clients)>>> =
        std::sync::OnceLock::new();
    let stamp: Stamp = sources
        .iter()
        .map(|p| {
            fs::metadata(p)
                .map(|m| (p.clone(), m.len(), m.modified().ok()))
                .map_err(|_| "无法读取已安装的 Antigravity 文件")
        })
        .collect::<Result<_, _>>()?;
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((previous, clients)) = guard.as_ref() {
            if previous == &stamp {
                return Ok(clients.clone());
            }
        }
    }
    let mut ids = BTreeSet::new();
    let mut secrets = BTreeSet::new();
    for source in sources {
        let found = clients_from_reader(
            fs::File::open(source).map_err(|_| "无法读取已安装的 Antigravity 文件")?,
        )?;
        ids.extend(found.ids);
        secrets.extend(found.secrets);
    }
    let result = Clients {
        ids: ids.into_iter().collect(),
        secrets: secrets.into_iter().collect(),
    };
    result.primary()?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((stamp, result.clone()));
    }
    Ok(result)
}
