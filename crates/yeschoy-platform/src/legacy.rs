//! 这个客户端用过别的名字：只出过测试版的“开饭”（`com.kaifan.desktop`）。那个
//! 名字留在这台电脑上的东西，搬回“YesChoy”（`com.yeschoy.desktop`）名下。
//!
//! 装过测试版的人换回来之后不该重新登录、重新接入，所以：
//!
//!   * 数据目录 `~/.kaifan` 整个改名成 `~/.yeschoy`。改不动（测试版还开着、文件
//!     被占用）就这次继续用那个目录，下次启动再搬。`~/.yeschoy` 已经在的话它就是
//!     数据目录，什么都不搬。
//!   * 密钥保存在数据目录下的 `secrets/vault.json`（仅当前用户可读，原子写入），
//!     不再读写系统登录钥匙串，避免自编译或不同签名版本反复弹出系统授权框。
//!     测试版名下的条目读到时再搬：现在的名字下没有，就去测试版的名字下找；抄
//!     过来、读回一致之后才删那边的。抄不过去也照样把值交出去，登录不会因此掉。
//!   * 写进别的应用里的“取密钥命令”带着客户端自己的路径。程序改名或挪了位置，
//!     那条命令就指向一个不存在的文件；`follow_helper` 把它改成现在的位置。
//!
//! 这里不写任何密钥内容到日志。
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const IDENTIFIER: &str = "com.yeschoy.desktop";
pub const OLD_IDENTIFIER: &str = "com.kaifan.desktop";
const HOME: &str = ".yeschoy";
const OLD_HOME: &str = ".kaifan";
/// “开饭”测试版的可执行文件名（不带扩展名）。
const OLD_BINARY: &str = "kaifan-desktop";
const SECRETS_DIR: &str = "secrets";
const VAULT_FILE: &str = "vault.json";
const VAULT_LOCK_FILE: &str = ".lock";
const MAX_VAULT_BYTES: u64 = 2 * 1024 * 1024;

static VAULT_MUTEX: Mutex<()> = Mutex::new(());

/// 客户端自己的数据目录。旧目录还没搬过来时就是旧目录，绝不会两边各建一份。
pub fn data_root(home: &Path) -> PathBuf {
    let current = home.join(HOME);
    if current.symlink_metadata().is_ok() {
        return current;
    }
    let old = home.join(OLD_HOME);
    if is_plain_directory(&old) {
        old
    } else {
        current
    }
}

fn is_plain_directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
}

/// 目标不存在、来源是个普通目录时改名。返回是否真的搬了。
fn adopt_directory(old: &Path, current: &Path) -> bool {
    if current.symlink_metadata().is_ok() || !is_plain_directory(old) {
        return false;
    }
    if let Some(parent) = current.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::rename(old, current).is_ok()
}

/// 搬数据目录。旧版客户端如果正在改某个应用的设置，它会一直拿着这把锁，做完
/// 还要把结果记回旧目录；这时候搬走，那条结果就记到了一个新建的空目录里，这边
/// 会把一次已经做完的接入当成没做完再改回去。所以它忙着就不搬，下次启动再说。
fn adopt_home(old: &Path, current: &Path) -> bool {
    if current.symlink_metadata().is_ok() || !is_plain_directory(old) {
        return false;
    }
    let lock = old.join("connection-recovery").join("operation.lock");
    let guard = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock)
    {
        Ok(file) if file.try_lock().is_ok() => Some(file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Ok(_) | Err(_) => return false,
    };
    // Windows 上目录里有文件开着就改不了名，先放手；别的系统拿着锁改名，旧版插不进来。
    #[cfg(windows)]
    drop(guard);
    let moved = adopt_directory(old, current);
    #[cfg(not(windows))]
    drop(guard);
    moved
}

/// 启动最早的一步：任何模块读写数据目录、拿锁、建窗口之前。
pub fn move_in() {
    if let Some(home) = crate::platform::user_home() {
        let moved = adopt_home(&home.join(OLD_HOME), &home.join(HOME));
        log::info!("legacy stage=home moved={moved}");
        #[cfg(target_os = "macos")]
        adopt_directory(
            &home.join("Library/WebKit").join(OLD_IDENTIFIER),
            &home.join("Library/WebKit").join(IDENTIFIER),
        );
    }
    // 系统按应用标识分给我们的目录：记住的站点、更新标记、安装包缓存，以及
    // 界面自己记的偏好（语言、静音、当前角色、挑过的型号和价格方案）。
    let mut roots = vec![dirs::data_dir(), dirs::data_local_dir(), dirs::cache_dir()];
    roots.dedup();
    for root in roots.into_iter().flatten() {
        adopt_directory(&root.join(OLD_IDENTIFIER), &root.join(IDENTIFIER));
    }
}

pub struct KeyFault;

pub(crate) trait Keys {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, KeyFault>;
    fn set(&self, service: &str, account: &str, value: &str) -> Result<(), KeyFault>;
    fn delete(&self, service: &str, account: &str) -> Result<(), KeyFault>;
    /// 搬旧密钥、写密钥、删密钥互相错开用的锁，放手就解开。别的进程（应用来取
    /// 密钥时起的那个）也认它。拿不到是 `None`。
    fn hold(&self) -> Option<Box<dyn std::any::Any>>;
}

type VaultData = BTreeMap<String, BTreeMap<String, String>>;

const VAULT_RETRY_DELAYS_MS: &[u64] = &[20, 40, 80, 120];

fn is_transient_vault_io(error: &io::Error, allow_already_exists: bool) -> bool {
    if error.kind() == io::ErrorKind::Interrupted {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33): Windows
        // Defender or another AV briefly holds the file during boot scans.
        if matches!(error.raw_os_error(), Some(32 | 33)) {
            return true;
        }
        if error.kind() == io::ErrorKind::PermissionDenied {
            return true;
        }
        if allow_already_exists && error.kind() == io::ErrorKind::AlreadyExists {
            return true;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = allow_already_exists;
    }
    false
}

fn retry_vault_io_with<T>(
    delays_ms: &[u64],
    mut is_retryable: impl FnMut(&io::Error) -> bool,
    mut sleep: impl FnMut(std::time::Duration),
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if attempt < delays_ms.len() && is_retryable(&error) => {
                sleep(std::time::Duration::from_millis(delays_ms[attempt]));
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// 用临时文件原子替换 `vault.json`。Windows 上杀毒软件短暂扫描新写的临时文件时
/// `fs::rename` 可能偶发 `PermissionDenied` 或共享冲突，短暂退避重试可避免误报存储不可用。
fn replace_vault_file(temp: &Path, target: &Path) -> io::Result<()> {
    retry_vault_io_with(
        VAULT_RETRY_DELAYS_MS,
        |error| is_transient_vault_io(error, true),
        std::thread::sleep,
        || fs::rename(temp, target),
    )
}

/// 开机瞬间杀毒软件可能短暂占用 `vault.json`，读端同样做短退避重试，免得
/// 启动恢复桥时因偶发共享冲突直接跳过起桥。
fn read_vault_file(path: &Path) -> io::Result<Vec<u8>> {
    retry_vault_io_with(
        VAULT_RETRY_DELAYS_MS,
        |error| is_transient_vault_io(error, false),
        std::thread::sleep,
        || fs::read(path),
    )
}

fn open_vault_lock(path: &Path, options: &OpenOptions) -> io::Result<File> {
    retry_vault_io_with(
        VAULT_RETRY_DELAYS_MS,
        |error| is_transient_vault_io(error, false),
        std::thread::sleep,
        || options.open(path),
    )
}

/// 存放在 `<data_root>/secrets/vault.json` 的本地受保护密钥文件存储。
///
/// 读不存在的文件或删不存在的条目时绝不新建任何目录，守住「不提前创建新数据目录、
/// 不破坏 `~/.kaifan` 迁移」与「未确认不写盘」两条约定。
pub(crate) struct FileKeys {
    root: PathBuf,
}

impl FileKeys {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn dir(&self) -> PathBuf {
        self.root.join(SECRETS_DIR)
    }

    fn vault_path(&self) -> PathBuf {
        self.dir().join(VAULT_FILE)
    }

    fn ensure_not_symlink(path: &Path) -> Result<(), KeyFault> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(KeyFault),
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(KeyFault),
        }
    }

    fn ensure_safe_dir_chain(&self) -> Result<(), KeyFault> {
        Self::ensure_not_symlink(&self.root)?;
        if let Ok(meta) = fs::symlink_metadata(&self.root) {
            if !meta.is_dir() {
                return Err(KeyFault);
            }
        }
        let dir = self.dir();
        Self::ensure_not_symlink(&dir)?;
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if !meta.is_dir() {
                return Err(KeyFault);
            }
        }
        Ok(())
    }

    fn ensure_safe_file(path: &Path, check_size: bool) -> Result<bool, KeyFault> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(KeyFault);
                }
                if check_size && meta.len() > MAX_VAULT_BYTES {
                    return Err(KeyFault);
                }
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(KeyFault),
        }
    }

    fn lock_vault_if_dir_exists(&self) -> Result<Option<File>, KeyFault> {
        let dir = self.dir();
        if !is_plain_directory(&dir) {
            return Ok(None);
        }
        let lock_path = dir.join(VAULT_LOCK_FILE);
        Self::ensure_safe_file(&lock_path, false)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = open_vault_lock(&lock_path, &options).map_err(|_| KeyFault)?;
        file.lock().map_err(|_| KeyFault)?;
        Ok(Some(file))
    }

    fn load_unlocked(&self) -> Result<VaultData, KeyFault> {
        self.ensure_safe_dir_chain()?;
        let path = self.vault_path();
        if !Self::ensure_safe_file(&path, true)? {
            return Ok(VaultData::new());
        }
        let bytes = read_vault_file(&path).map_err(|_| KeyFault)?;
        if bytes.len() as u64 > MAX_VAULT_BYTES {
            return Err(KeyFault);
        }
        if bytes.is_empty() {
            return Ok(VaultData::new());
        }
        serde_json::from_slice(&bytes).map_err(|_| KeyFault)
    }

    fn ensure_dir_created(&self) -> Result<(), KeyFault> {
        self.ensure_safe_dir_chain()?;
        let dir = self.dir();
        fs::create_dir_all(&dir).map_err(|_| KeyFault)?;
        self.ensure_safe_dir_chain()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|_| KeyFault)?;
        }
        Ok(())
    }

    fn save_unlocked(&self, data: &VaultData) -> Result<(), KeyFault> {
        self.ensure_dir_created()?;
        let path = self.vault_path();
        Self::ensure_safe_file(&path, true)?;
        let bytes = serde_json::to_vec(data).map_err(|_| KeyFault)?;
        if bytes.len() as u64 > MAX_VAULT_BYTES {
            return Err(KeyFault);
        }
        let dir = self.dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let mut created = None;
        for attempt in 0..16u8 {
            let candidate = dir.join(format!(
                ".{VAULT_FILE}.yeschoy-{}-{nanos}-{attempt}.tmp",
                std::process::id()
            ));
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&candidate) {
                Ok(file) => {
                    created = Some((candidate, file));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(KeyFault),
            }
        }
        let (temp, mut file) = created.ok_or(KeyFault)?;
        let write_result = (|| -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        })();
        drop(file);
        if write_result.is_err() {
            let _ = fs::remove_file(&temp);
            return Err(KeyFault);
        }
        if replace_vault_file(&temp, &path).is_err() {
            let _ = fs::remove_file(&temp);
            return Err(KeyFault);
        }
        #[cfg(not(target_os = "windows"))]
        if let Ok(parent) = File::open(&dir) {
            let _ = parent.sync_all();
        }
        Ok(())
    }
}

impl Keys for FileKeys {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, KeyFault> {
        let _thread_guard = VAULT_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_safe_dir_chain()?;
        let path = self.vault_path();
        if !Self::ensure_safe_file(&path, true)? {
            return Ok(None);
        }
        let _file_guard = self.lock_vault_if_dir_exists()?;
        let data = self.load_unlocked()?;
        Ok(data
            .get(service)
            .and_then(|accounts| accounts.get(account))
            .cloned())
    }

    fn set(&self, service: &str, account: &str, value: &str) -> Result<(), KeyFault> {
        let _thread_guard = VAULT_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_dir_created()?;
        let _file_guard = self.lock_vault_if_dir_exists()?;
        let mut data = self.load_unlocked()?;
        data.entry(service.to_owned())
            .or_default()
            .insert(account.to_owned(), value.to_owned());
        self.save_unlocked(&data)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), KeyFault> {
        let _thread_guard = VAULT_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_safe_dir_chain()?;
        let path = self.vault_path();
        if !Self::ensure_safe_file(&path, true)? {
            return Ok(());
        }
        let _file_guard = self.lock_vault_if_dir_exists()?;
        let mut data = self.load_unlocked()?;
        let removed = if let Some(accounts) = data.get_mut(service) {
            let existed = accounts.remove(account).is_some();
            if accounts.is_empty() {
                data.remove(service);
            }
            existed
        } else {
            false
        };
        if removed {
            self.save_unlocked(&data)?;
        }
        Ok(())
    }

    fn hold(&self) -> Option<Box<dyn std::any::Any>> {
        if !is_plain_directory(&self.root) {
            return None;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join("keys.lock"))
            .ok()?;
        file.lock().ok()?;
        Some(Box::new(file))
    }
}

pub(crate) struct OsKeys;

impl OsKeys {
    fn file_keys() -> Result<FileKeys, KeyFault> {
        let home = crate::platform::user_home().ok_or(KeyFault)?;
        Ok(FileKeys::new(data_root(&home)))
    }
}

impl Keys for OsKeys {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, KeyFault> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(found) = memory_keychain::with(|keys| {
            keys.get(&(service.to_owned(), account.to_owned())).cloned()
        }) {
            return Ok(found);
        }
        Self::file_keys()?.get(service, account)
    }
    fn set(&self, service: &str, account: &str, value: &str) -> Result<(), KeyFault> {
        #[cfg(any(test, feature = "test-support"))]
        if memory_keychain::with(|keys| {
            keys.insert((service.to_owned(), account.to_owned()), value.to_owned());
        })
        .is_some()
        {
            return Ok(());
        }
        Self::file_keys()?.set(service, account, value)
    }
    fn delete(&self, service: &str, account: &str) -> Result<(), KeyFault> {
        #[cfg(any(test, feature = "test-support"))]
        if memory_keychain::with(|keys| {
            keys.remove(&(service.to_owned(), account.to_owned()));
        })
        .is_some()
        {
            return Ok(());
        }
        Self::file_keys()?.delete(service, account)
    }
    fn hold(&self) -> Option<Box<dyn std::any::Any>> {
        // 内存钥匙串没有别的进程要错开，也不该去碰真实的数据目录。
        #[cfg(any(test, feature = "test-support"))]
        if memory_keychain::with(|_| ()).is_some() {
            return None;
        }
        // 只用已经有的数据目录，不新建：取密钥的进程比搬目录那一步还早，它要是
        // 先建了新目录，旧目录就再也搬不过来。
        Self::file_keys().ok()?.hold()
    }
}

/// 改名前同一类条目用的名字。
pub(crate) fn old_service(service: &str) -> Option<String> {
    service
        .strip_prefix(IDENTIFIER)
        .map(|rest| format!("{OLD_IDENTIFIER}{rest}"))
}

/// 读一条密钥；新名字下没有就从旧名字下搬过来。
pub(crate) fn read_secret_in(
    keys: &impl Keys,
    service: &str,
    account: &str,
) -> Result<Option<String>, KeyFault> {
    if let Some(value) = keys.get(service, account)? {
        return Ok(Some(value));
    }
    let Some(old) = old_service(service) else {
        return Ok(None);
    };
    let Some(value) = keys.get(&old, account)? else {
        return Ok(None);
    };
    // 从读到旧的到抄过去之间，别的进程可能刚写了新的、或者刚删掉：照着手里这份
    // 旧的抄，就把人家的盖掉了。所以拿着锁再看一遍才抄；拿不到锁这次就不搬，
    // 值照样交出去。
    let Some(guard) = keys.hold() else {
        return Ok(Some(value));
    };
    if let Some(newer) = keys.get(service, account)? {
        return Ok(Some(newer));
    }
    let Some(value) = keys.get(&old, account)? else {
        return Ok(None);
    };
    // 旧版客户端如果还留着这条，它拿着旧的续期凭据去换新的，会把这边挤下线。
    // 所以搬完就删；但只在新的那条确实读得回来之后。
    let copied = keys.set(service, account, &value).is_ok()
        && keys.get(service, account).ok().flatten().as_deref() == Some(value.as_str());
    drop(guard);
    if copied {
        let _ = keys.delete(&old, account);
    }
    Ok(Some(value))
}

/// 写一条密钥。旧名字下那条随之作废，免得以后删掉新的时它又冒出来。
pub(crate) fn write_secret_in(
    keys: &impl Keys,
    service: &str,
    account: &str,
    value: &str,
) -> Result<(), KeyFault> {
    let guard = keys.hold();
    keys.set(service, account, value)?;
    drop(guard);
    if let Some(old) = old_service(service) {
        let _ = keys.delete(&old, account);
    }
    Ok(())
}

/// 删一条密钥，新旧两个名字下都删：旧的删不掉就算没删成，否则下次读又搬回来。
pub(crate) fn delete_secret_in(
    keys: &impl Keys,
    service: &str,
    account: &str,
) -> Result<(), KeyFault> {
    let _guard = keys.hold();
    keys.delete(service, account)?;
    match old_service(service) {
        Some(old) => keys.delete(&old, account),
        None => Ok(()),
    }
}

pub fn read_secret(service: &str, account: &str) -> Result<Option<String>, KeyFault> {
    read_secret_in(&OsKeys, service, account)
}

pub fn write_secret(service: &str, account: &str, value: &str) -> Result<(), KeyFault> {
    write_secret_in(&OsKeys, service, account, value)
}

pub fn delete_secret(service: &str, account: &str) -> Result<(), KeyFault> {
    delete_secret_in(&OsKeys, service, account)
}

/// 取密钥命令里的客户端路径该不该跟到 `current`：它已经不存在了，或者它是改名前
/// 的那个程序（旧版还装着也一样——它读不到已经搬走的密钥），或者它是以前写下的
/// 带 `\\?\` 前缀的写法（文件在，但应用跑不起来这条命令）。
pub fn should_follow(old: &Path, current: &Path) -> bool {
    old != current
        && (!old.exists()
            || old
                .file_stem()
                .is_some_and(|stem| stem.eq_ignore_ascii_case(OLD_BINARY))
            || is_long_path_spelling_of(old, current))
}

/// `old` 是不是 `current` 这同一个文件、只是写成了带 `\\?\` 前缀的样子。
fn is_long_path_spelling_of(old: &Path, current: &Path) -> bool {
    old.to_str()
        .and_then(crate::platform::without_long_path_prefix)
        .is_some_and(|plain| Path::new(plain) == current)
}

/// 拆开 `'<路径>' credential-helper <应用>` 这样的命令，取出路径。
fn helper_executable(command: &str, tool: &str) -> Option<(String, &'static str)> {
    let (quoted, kind) = [" gateway-credential-helper ", " credential-helper "]
        .into_iter()
        .find_map(|kind| {
            command
                .strip_suffix(tool)
                .and_then(|rest| rest.strip_suffix(kind))
                .map(|quoted| (quoted, kind))
        })?;
    let path = if let Some(inner) = quoted
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        inner.replace("'\\''", "'")
    } else if let Some(inner) = quoted
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        inner.to_owned()
    } else {
        return None;
    };
    (!path.is_empty()).then_some((path, kind))
}

/// 这条取密钥命令换成 `current` 之后的样子；不用换、认不出来都是 `None`。
/// `quote` 是当前平台给路径加引号的规则，加不了引号时返回空串。
pub fn followed_command(
    command: &str,
    tool: &str,
    current: &Path,
    quote: impl Fn(&str) -> String,
) -> Option<String> {
    let (old, kind) = helper_executable(command, tool)?;
    if !should_follow(Path::new(&old), current) {
        return None;
    }
    let quoted = quote(current.to_str()?);
    (!quoted.is_empty()).then(|| format!("{quoted}{kind}{tool}"))
}

/// 测试用的内存钥匙串，按线程生效：哪个线程 `arm()` 过，哪个线程上走 `OsKeys` 的读写
/// 就落在内存里，不碰系统钥匙串；别的线程、别的测试照旧。
///
/// 只对不跳线程的路径有效：`spawn_blocking` 里的钥匙串访问会绕过它，直接打到真钥匙串上。
/// 用它的测试要先确认被测路径没有这种跳转。
#[cfg(any(test, feature = "test-support"))]
pub mod memory_keychain {
    use std::{cell::RefCell, collections::BTreeMap};

    type Keys = BTreeMap<(String, String), String>;

    thread_local! {
        static ARMED: RefCell<Option<Keys>> = const { RefCell::new(None) };
    }

    #[must_use = "钥匙串只在这个守卫活着的时候是内存版"]
    pub struct Armed;

    pub fn arm() -> Armed {
        ARMED.with(|armed| *armed.borrow_mut() = Some(Keys::new()));
        Armed
    }

    impl Drop for Armed {
        fn drop(&mut self) {
            ARMED.with(|armed| *armed.borrow_mut() = None);
        }
    }

    /// 在内存钥匙串上做点事；这个线程没 `arm()` 过就是 `None`，调用方走真实路径。
    pub(super) fn with<R>(operation: impl FnOnce(&mut Keys) -> R) -> Option<R> {
        ARMED.with(|armed| armed.borrow_mut().as_mut().map(operation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::BTreeMap};

    /// 每个测试一个新建的空目录，名字带进程号和时间，不和别的测试撞。
    fn scratch_home(label: &str) -> std::io::Result<PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path =
            std::env::temp_dir().join(format!("yeschoy-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(path)
    }

    #[derive(Default)]
    struct Memory {
        entries: RefCell<BTreeMap<(String, String), String>>,
        refuse_writes_to: Option<&'static str>,
        /// 别的进程在我们读完旧的、拿到锁之前做的事。
        meanwhile: RefCell<Option<Meanwhile>>,
        /// 锁拿不到。
        locked: bool,
    }
    type Meanwhile = Box<dyn FnOnce(&Memory)>;

    impl Memory {
        fn with(entries: &[(&str, &str, &str)]) -> Self {
            let memory = Self::default();
            for (service, account, value) in entries {
                memory.entries.borrow_mut().insert(
                    ((*service).to_owned(), (*account).to_owned()),
                    (*value).to_owned(),
                );
            }
            memory
        }
        fn has(&self, service: &str, account: &str) -> bool {
            self.entries
                .borrow()
                .contains_key(&(service.to_owned(), account.to_owned()))
        }
    }

    impl Keys for Memory {
        fn get(&self, service: &str, account: &str) -> Result<Option<String>, KeyFault> {
            Ok(self
                .entries
                .borrow()
                .get(&(service.to_owned(), account.to_owned()))
                .cloned())
        }
        fn set(&self, service: &str, account: &str, value: &str) -> Result<(), KeyFault> {
            if self.refuse_writes_to == Some(service) {
                return Err(KeyFault);
            }
            self.entries
                .borrow_mut()
                .insert((service.to_owned(), account.to_owned()), value.to_owned());
            Ok(())
        }
        fn delete(&self, service: &str, account: &str) -> Result<(), KeyFault> {
            self.entries
                .borrow_mut()
                .remove(&(service.to_owned(), account.to_owned()));
            Ok(())
        }
        fn hold(&self) -> Option<Box<dyn std::any::Any>> {
            if self.locked {
                return None;
            }
            if let Some(act) = self.meanwhile.borrow_mut().take() {
                act(self);
            }
            Some(Box::new(()))
        }
    }

    const NEW: &str = "com.yeschoy.desktop.account";
    const OLD: &str = "com.kaifan.desktop.account";

    fn read(keys: &Memory) -> Option<String> {
        read_secret_in(keys, NEW, "session").ok().flatten()
    }

    #[test]
    fn an_old_login_is_adopted_once_and_the_old_copy_is_removed() {
        let keys = Memory::with(&[(OLD, "session", "refresh-1")]);
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
        assert!(keys.has(NEW, "session"));
        assert!(!keys.has(OLD, "session"));
        // 再读一次：已经搬完，结果一样。
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
    }

    #[test]
    fn a_failed_copy_keeps_the_old_login_usable_and_retries_later() {
        let mut keys = Memory::with(&[(OLD, "session", "refresh-1")]);
        keys.refuse_writes_to = Some(NEW);
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
        assert!(keys.has(OLD, "session"));
        assert!(!keys.has(NEW, "session"));
        keys.refuse_writes_to = None;
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
        assert!(!keys.has(OLD, "session"));
    }

    #[test]
    fn the_new_entry_wins_and_nothing_is_touched_when_there_is_no_old_one() {
        let keys = Memory::with(&[(NEW, "session", "new"), (OLD, "session", "stale")]);
        assert_eq!(read(&keys).as_deref(), Some("new"));
        assert!(keys.has(OLD, "session"));
        assert_eq!(read(&Memory::default()), None);
    }

    /// 正要把旧的抄过去时，别的进程刚写了新的（重新接入）或刚删掉（改回原样）：
    /// 不拿手里那份旧的去盖。
    #[test]
    fn adopting_never_overwrites_what_another_process_just_did() {
        let keys = Memory::with(&[(OLD, "session", "stale")]);
        *keys.meanwhile.borrow_mut() = Some(Box::new(|keys: &Memory| {
            keys.entries
                .borrow_mut()
                .insert((NEW.to_owned(), "session".to_owned()), "fresh".to_owned());
            keys.entries
                .borrow_mut()
                .remove(&(OLD.to_owned(), "session".to_owned()));
        }));
        assert_eq!(read(&keys).as_deref(), Some("fresh"));
        assert_eq!(read(&keys).as_deref(), Some("fresh"));

        let keys = Memory::with(&[(OLD, "session", "stale")]);
        *keys.meanwhile.borrow_mut() = Some(Box::new(|keys: &Memory| {
            keys.entries.borrow_mut().clear();
        }));
        assert_eq!(read(&keys), None);
        assert!(!keys.has(NEW, "session"));
    }

    /// 锁拿不到（数据目录还没有）：值照样给，但不搬，等下次。
    #[test]
    fn adopting_waits_for_next_time_when_the_lock_is_unavailable() {
        let mut keys = Memory::with(&[(OLD, "session", "refresh-1")]);
        keys.locked = true;
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
        assert!(keys.has(OLD, "session") && !keys.has(NEW, "session"));
        keys.locked = false;
        assert_eq!(read(&keys).as_deref(), Some("refresh-1"));
        assert!(!keys.has(OLD, "session") && keys.has(NEW, "session"));
    }

    #[test]
    fn signing_in_or_out_never_lets_a_stale_old_login_come_back() {
        let keys = Memory::with(&[(OLD, "session", "stale")]);
        assert!(write_secret_in(&keys, NEW, "session", "fresh").is_ok());
        assert!(!keys.has(OLD, "session"));
        assert!(delete_secret_in(&keys, NEW, "session").is_ok());
        assert_eq!(read(&keys), None);

        let keys = Memory::with(&[(OLD, "session", "stale")]);
        assert!(delete_secret_in(&keys, NEW, "session").is_ok());
        assert_eq!(read(&keys), None);
    }

    #[test]
    fn only_our_own_services_have_an_old_name() {
        assert_eq!(old_service(NEW).as_deref(), Some(OLD));
        assert_eq!(old_service("Claude Code-credentials"), None);
    }

    #[test]
    fn the_old_data_directory_is_renamed_once_and_never_split_in_two() {
        let home = scratch_home("legacy-home").unwrap();
        let home = home.as_path();
        // 全新安装：直接用新名字。
        assert_eq!(data_root(home), home.join(HOME));
        std::fs::create_dir_all(home.join(OLD_HOME).join("tools")).unwrap();
        std::fs::write(home.join(OLD_HOME).join("device-id"), "abc").unwrap();
        // 还没搬：继续用旧目录。
        assert_eq!(data_root(home), home.join(OLD_HOME));
        assert!(adopt_directory(&home.join(OLD_HOME), &home.join(HOME)));
        assert_eq!(data_root(home), home.join(HOME));
        assert_eq!(
            std::fs::read_to_string(home.join(HOME).join("device-id")).unwrap(),
            "abc"
        );
        assert!(!home.join(OLD_HOME).exists());
        // 旧版又被打开、重新建了旧目录：不再搬，也不覆盖新目录。
        std::fs::create_dir_all(home.join(OLD_HOME)).unwrap();
        assert!(!adopt_directory(&home.join(OLD_HOME), &home.join(HOME)));
        assert_eq!(data_root(home), home.join(HOME));
    }

    #[test]
    fn the_data_directory_stays_put_while_an_old_client_is_mid_operation() {
        let home = scratch_home("legacy-busy").unwrap();
        let (old, current) = (home.as_path().join(OLD_HOME), home.as_path().join(HOME));
        let recovery = old.join("connection-recovery");
        std::fs::create_dir_all(&recovery).unwrap();
        std::fs::write(recovery.join("claude_code.journal"), "pending").unwrap();
        // 旧版客户端做到一半：锁在它手里。
        let busy = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(recovery.join("operation.lock"))
            .unwrap();
        busy.lock().unwrap();
        assert!(!adopt_home(&old, &current));
        assert!(recovery.join("claude_code.journal").exists());
        assert_eq!(data_root(home.as_path()), old);
        // 它做完了：这次搬走，记录跟着过来。
        drop(busy);
        assert!(adopt_home(&old, &current));
        assert_eq!(
            std::fs::read_to_string(current.join("connection-recovery/claude_code.journal"))
                .unwrap(),
            "pending"
        );
        assert!(!old.exists());
    }

    fn quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\\''"))
    }

    #[test]
    fn a_helper_command_follows_the_renamed_client() {
        let current = Path::new("/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop");
        let old = "'/Applications/开饭.app/Contents/MacOS/kaifan-desktop'";
        assert_eq!(
            followed_command(
                &format!("{old} gateway-credential-helper claude_code"),
                "claude_code",
                current,
                quote
            )
            .as_deref(),
            Some("'/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop' gateway-credential-helper claude_code")
        );
        assert_eq!(
            followed_command(&format!("{old} credential-helper pi"), "pi", current, quote)
                .as_deref(),
            Some("'/Applications/YesChoy.app/Contents/MacOS/yeschoy-desktop' credential-helper pi")
        );
        // Windows 的写法。
        assert!(followed_command(
            "\"C:\\Users\\a\\AppData\\Local\\开饭\\kaifan-desktop.exe\" credential-helper pi",
            "pi",
            current,
            quote
        )
        .is_some());
    }

    #[test]
    fn a_helper_command_written_with_the_long_path_prefix_is_rewritten_plainly() {
        let current = Path::new(r"C:\Users\a\AppData\Local\YesChoy\yeschoy.exe");
        assert!(is_long_path_spelling_of(
            Path::new(r"\\?\C:\Users\a\AppData\Local\YesChoy\yeschoy.exe"),
            current
        ));
        // 另一份客户端的，不抢；已经是普通写法的，不用动。
        assert!(!is_long_path_spelling_of(
            Path::new(r"\\?\D:\Other\YesChoy\yeschoy.exe"),
            current
        ));
        assert!(!is_long_path_spelling_of(current, current));

        let windows_quote = |value: &str| format!("\"{value}\"");
        assert_eq!(
            followed_command(
                r#""\\?\C:\Users\a\AppData\Local\YesChoy\yeschoy.exe" gateway-credential-helper claude_code"#,
                "claude_code",
                current,
                windows_quote
            )
            .as_deref(),
            Some(
                r#""C:\Users\a\AppData\Local\YesChoy\yeschoy.exe" gateway-credential-helper claude_code"#
            )
        );
    }

    #[test]
    fn a_helper_command_is_left_alone_when_it_is_current_foreign_or_still_valid() {
        let home = scratch_home("legacy-helper").unwrap();
        let other = home.join("yeschoy-desktop");
        std::fs::write(&other, b"").unwrap();
        let current = Path::new("/opt/yeschoy/yeschoy-desktop");
        let command = |path: &str| format!("{} credential-helper pi", quote(path));
        // 已经是现在的位置。
        assert_eq!(
            followed_command(
                &command("/opt/yeschoy/yeschoy-desktop"),
                "pi",
                current,
                quote
            ),
            None
        );
        // 另一份还在的客户端（比如同时装了两份）：不抢。
        assert_eq!(
            followed_command(&command(other.to_str().unwrap()), "pi", current, quote),
            None
        );
        // 不是我们的命令、是别的应用的命令。
        assert_eq!(
            followed_command("op read op://x/y", "pi", current, quote),
            None
        );
        assert_eq!(
            followed_command(
                &command("/gone/yeschoy-desktop"),
                "claude_code",
                current,
                quote
            ),
            None
        );
        // 挪了位置、原处已经没有了：跟过去。
        assert!(
            followed_command(&command("/gone/yeschoy-desktop"), "pi", current, quote).is_some()
        );
    }

    #[test]
    fn file_keys_read_and_delete_on_empty_root_do_not_create_files() {
        let home = scratch_home("file-keys-empty").unwrap();
        let root = home.join(HOME);
        let keys = FileKeys::new(root.clone());
        assert_eq!(read_secret_in(&keys, NEW, "session").ok(), Some(None));
        assert!(delete_secret_in(&keys, NEW, "session").is_ok());
        assert!(!root.exists());
    }

    #[test]
    fn file_keys_round_trip_special_names_and_legacy_adoption() {
        let home = scratch_home("file-keys-roundtrip").unwrap();
        let root = home.join(HOME);
        let keys = FileKeys::new(root.clone());

        let account = "app-token:https://example.com:8443/v1";
        assert!(write_secret_in(&keys, OLD, account, "old-token").is_ok());
        assert_eq!(
            read_secret_in(&keys, NEW, account)
                .ok()
                .flatten()
                .as_deref(),
            Some("old-token")
        );
        // 旧名字下的条目已被搬走并删除。
        assert_eq!(keys.get(OLD, account).ok(), Some(None));
        assert_eq!(
            keys.get(NEW, account).ok().flatten().as_deref(),
            Some("old-token")
        );

        assert!(write_secret_in(&keys, NEW, account, "new-token").is_ok());
        assert_eq!(
            read_secret_in(&keys, NEW, account)
                .ok()
                .flatten()
                .as_deref(),
            Some("new-token")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(root.join(SECRETS_DIR))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = fs::metadata(root.join(SECRETS_DIR).join(VAULT_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        assert!(delete_secret_in(&keys, NEW, account).is_ok());
        assert_eq!(read_secret_in(&keys, NEW, account).ok(), Some(None));
    }

    #[cfg(unix)]
    #[test]
    fn file_keys_refuses_symlinked_secrets_dir_or_vault() {
        use std::os::unix::fs::symlink;

        let home = scratch_home("file-keys-symlink").unwrap();
        let root = home.join(HOME);
        fs::create_dir_all(&root).unwrap();
        let decoy = home.join("decoy");
        fs::create_dir_all(&decoy).unwrap();
        symlink(&decoy, root.join(SECRETS_DIR)).unwrap();

        let keys = FileKeys::new(root.clone());
        assert!(keys.get(NEW, "session").is_err());
        assert!(keys.set(NEW, "session", "secret").is_err());

        fs::remove_file(root.join(SECRETS_DIR)).unwrap();
        fs::create_dir_all(root.join(SECRETS_DIR)).unwrap();
        let target_file = decoy.join("outside.json");
        fs::write(&target_file, "{}").unwrap();
        symlink(&target_file, root.join(SECRETS_DIR).join(VAULT_FILE)).unwrap();

        assert!(keys.get(NEW, "session").is_err());
        assert!(keys.set(NEW, "session", "secret").is_err());
        assert!(keys.delete(NEW, "session").is_err());
    }

    #[test]
    fn vault_io_retry_recovers_from_transient_errors_and_stops_on_permanent_ones() {
        let mut attempts = 0usize;
        let mut slept = Vec::new();
        let value = retry_vault_io_with(
            &[10, 20, 40],
            |error| error.kind() == io::ErrorKind::PermissionDenied,
            |delay| slept.push(delay.as_millis()),
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "av scan"))
                } else {
                    Ok(42usize)
                }
            },
        )
        .unwrap();
        assert_eq!(value, 42);
        assert_eq!(attempts, 3);
        assert_eq!(slept, vec![10, 20]);

        let mut permanent_attempts = 0usize;
        let err = retry_vault_io_with(
            &[10, 20],
            |error| error.kind() == io::ErrorKind::PermissionDenied,
            |_| panic!("non-retryable error must not sleep"),
            || {
                permanent_attempts += 1;
                Err::<(), _>(io::Error::new(io::ErrorKind::NotFound, "missing"))
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(permanent_attempts, 1);

        let mut exhausted_attempts = 0usize;
        let err = retry_vault_io_with(
            &[5, 10],
            |error| error.kind() == io::ErrorKind::PermissionDenied,
            |_| {},
            || {
                exhausted_attempts += 1;
                Err::<(), _>(io::Error::new(io::ErrorKind::PermissionDenied, "locked"))
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(exhausted_attempts, 3);
    }
}
