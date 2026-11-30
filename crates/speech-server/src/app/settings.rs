//! Настройки запуска сервера: конфигурационный файл и переменные окружения.
//!
//! Один файл описывает, как сервер работает: где слушает, нужен ли токен, каким адресам
//! разрешён браузерный доступ, где лежат данные. Переменные окружения продолжают работать
//! и сильнее файла: ими удобно разово переопределить значение, не правя файл (и на них
//! опирается оболочка настольного приложения).
//!
//! Файл читается по порядку: путь из `SPEECH_STUDIO_CONFIG`, затем `./speech-studio.toml`
//! (рядом с тем, откуда запустили), затем `~/.config/speech-studio/server.toml`, затем
//! `~/.local/share/speech-studio/server.toml`. Первый найденный и берётся. Нет файла — это
//! не ошибка: работает локальный режим, как раньше.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Имя файла настроек, которое ищется рядом с местом запуска.
pub const CONFIG_FILE: &str = "speech-studio.toml";
/// Переменная с путём к файлу настроек: если задана, ищется только он.
pub const CONFIG_ENV: &str = "SPEECH_STUDIO_CONFIG";

/// Что прочитано из файла. Пустые поля означают «не задано в файле».
#[derive(Debug, Default, Clone)]
pub struct Settings {
    /// Адрес прослушивания, например `0.0.0.0` или `127.0.0.1`.
    pub bind: Option<IpAddr>,
    /// Порт службы.
    pub port: Option<u16>,
    /// Токен доступа: в сетевом режиме обязателен.
    pub token: Option<String>,
    /// Источники браузера, которым разрешён доступ с другого адреса.
    pub allowed_origins: Vec<String>,
    /// Каталог данных: модели, голоса, проекты.
    pub data_dir: Option<PathBuf>,
    /// Не пытаться открывать системные диалоги даже при графическом сеансе.
    pub no_gui: bool,
    /// Путь к файлу, из которого прочитаны настройки (для журнала и понятных ошибок).
    pub from: Option<PathBuf>,
}

impl Settings {
    /// Где может лежать файл настроек, по порядку поиска.
    pub fn search_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Ok(explicit) = std::env::var(CONFIG_ENV) {
            let explicit = explicit.trim();
            if !explicit.is_empty() {
                return vec![PathBuf::from(explicit)];
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            paths.push(cwd.join(CONFIG_FILE));
        }
        if let Ok(home) = std::env::var("HOME") {
            let home = PathBuf::from(home);
            paths.push(home.join(".config/speech-studio/server.toml"));
            paths.push(home.join(".local/share/speech-studio/server.toml"));
        }
        paths
    }

    /// Прочитать настройки: найденный файл, затем значения по умолчанию.
    pub fn load() -> Result<Settings, String> {
        for path in Self::search_paths() {
            if path.is_file() {
                return Self::from_file(&path);
            }
            // Явно указанный путь, которого нет, — это ошибка, а не «нет настроек».
            if std::env::var(CONFIG_ENV).map(|v| !v.trim().is_empty()).unwrap_or(false) {
                return Err(format!("Файл настроек {CONFIG_ENV}={} не найден", path.display()));
            }
        }
        Ok(Settings::default())
    }

    /// Прочитать один файл. Непонятное значение — ошибка с указанием строки, а не молчаливый дефолт.
    pub fn from_file(path: &Path) -> Result<Settings, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("Файл настроек {} не читается: {e}", path.display()))?;
        let value: toml::Value = toml::from_str(&text)
            .map_err(|e| format!("Файл настроек {} разобран с ошибкой: {e}", path.display()))?;
        let mut settings = Settings { from: Some(path.to_path_buf()), ..Settings::default() };

        let table = value.as_table().ok_or_else(|| format!("Файл настроек {}: ожидался набор ключей", path.display()))?;

        // Допустимы два вида: ключи в корне и в разделе [server]. Второй понятнее, поэтому
        // в примере используется он; оба поддерживаются, чтобы простой файл тоже работал.
        let mut sections: Vec<&toml::value::Table> = vec![table];
        for name in ["server", "access", "data"] {
            if let Some(section) = table.get(name).and_then(|v| v.as_table()) {
                sections.push(section);
            }
        }

        for section in sections {
            if let Some(value) = section.get("bind").or_else(|| section.get("listen")).and_then(|v| v.as_str()) {
                settings.bind = Some(value.parse().map_err(|_| {
                    format!("Файл настроек {}: bind = «{value}» — это не IP-адрес (нужно, например, 0.0.0.0 или 127.0.0.1)", path.display())
                })?);
            }
            if let Some(value) = section.get("port").and_then(|v| v.as_integer()) {
                settings.port = Some(u16::try_from(value).map_err(|_| {
                    format!("Файл настроек {}: port = {value} — порт должен быть от 1 до 65535", path.display())
                })?);
            }
            if let Some(value) = section.get("token").and_then(|v| v.as_str()) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    settings.token = Some(trimmed.to_string());
                }
            }
            if let Some(value) = section.get("allowed_origins").and_then(|v| v.as_array()) {
                settings.allowed_origins = value
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.trim().trim_end_matches('/').to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            } else if let Some(value) = section.get("allowed_origins").and_then(|v| v.as_str()) {
                settings.allowed_origins =
                    value.split(',').map(|s| s.trim().trim_end_matches('/').to_string()).filter(|s| !s.is_empty()).collect();
            }
            if let Some(value) = section.get("data_dir").or_else(|| section.get("root")).and_then(|v| v.as_str()) {
                settings.data_dir = Some(PathBuf::from(value));
            }
            if let Some(value) = section.get("no_gui").and_then(|v| v.as_bool()) {
                settings.no_gui = value;
            }
        }
        Ok(settings)
    }

    /// Значение настройки: переменная окружения сильнее файла.
    fn effective(name: &str, from_file: Option<String>) -> Option<String> {
        match std::env::var(name) {
            Ok(value) if !value.trim().is_empty() => Some(value),
            _ => from_file,
        }
    }

    /// Адрес прослушивания: переменная, файл, иначе петля.
    pub fn bind(&self) -> Result<IpAddr, String> {
        let raw = Self::effective(crate::app::service::BIND_ENV, self.bind.map(|ip| ip.to_string()));
        match raw {
            None => Ok("127.0.0.1".parse().expect("петля разбирается")),
            Some(value) => value
                .trim()
                .parse()
                .map_err(|_| format!("{}={value}: это не IP-адрес для прослушивания", crate::app::service::BIND_ENV)),
        }
    }

    /// Порт службы: переменная, файл, иначе 8797.
    pub fn port(&self) -> Result<u16, String> {
        let raw = Self::effective(crate::app::service::PORT_ENV, self.port.map(|p| p.to_string()));
        match raw {
            None => Ok(crate::app::service::DEFAULT_PORT),
            Some(value) => value
                .trim()
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or_else(|| format!("{}={value}: порт должен быть числом от 1 до 65535", crate::app::service::PORT_ENV)),
        }
    }

    /// Токен доступа: переменная, файл. Пустой — токена нет.
    pub fn token(&self) -> Option<String> {
        Self::effective(crate::app::service::TOKEN_ENV, self.token.clone())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// Разрешённые источники браузера: переменная (через запятую), иначе файл.
    pub fn allowed_origins(&self) -> Vec<String> {
        match std::env::var(crate::app::service::ORIGINS_ENV) {
            Ok(value) if !value.trim().is_empty() => value
                .split(',')
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            _ => self.allowed_origins.clone(),
        }
    }

    /// Каталог данных: переменная, файл, иначе рабочий каталог процесса.
    pub fn data_dir(&self, cwd: &Path) -> PathBuf {
        match std::env::var("SPEECH_STUDIO_ROOT") {
            Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
            _ => self.data_dir.clone().unwrap_or_else(|| cwd.to_path_buf()),
        }
    }

    /// Сеть ли это: адрес прослушивания не петля.
    pub fn is_network(&self) -> Result<bool, String> {
        Ok(!self.bind()?.is_loopback())
    }

    /// Понятная ошибка, если сетевой режим без токена. Возвращает текст для человека.
    pub fn check(&self) -> Result<(), String> {
        let bind = self.bind()?;
        self.port()?;
        if !bind.is_loopback() && self.token().is_none() {
            return Err(format!(
                "Сетевой режим: слушать {bind} значит открыть API всем. Задайте токен в файле настроек \
                 ({CONFIG_FILE}: token = \"длинная случайная строка\") или переменной {}, либо оставьте \
                 адрес прослушивания 127.0.0.1, чтобы сервис обслуживал только этот компьютер.",
                crate::app::service::TOKEN_ENV
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Settings {
        let dir = std::env::temp_dir().join(format!("cfg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.toml", uuid::Uuid::new_v4().simple()));
        std::fs::write(&path, text).unwrap();
        let result = Settings::from_file(&path).unwrap();
        std::fs::remove_file(&path).ok();
        result
    }

    #[test]
    fn a_section_file_gives_bind_port_token_and_origins() {
        let settings = parse(
            r#"
[server]
bind = "0.0.0.0"
port = 8899
token = "secret"
allowed_origins = ["https://studio.example:8899", "http://192.0.2.10:8899/"]
data_dir = "/srv/speech"
no_gui = true
"#,
        );
        assert_eq!(settings.bind, Some("0.0.0.0".parse().unwrap()));
        assert_eq!(settings.port, Some(8899));
        assert_eq!(settings.token.as_deref(), Some("secret"));
        assert_eq!(settings.allowed_origins, vec!["https://studio.example:8899", "http://192.0.2.10:8899"]);
        assert_eq!(settings.data_dir.as_deref(), Some(Path::new("/srv/speech")));
        assert!(settings.no_gui);
    }

    #[test]
    fn a_flat_file_without_sections_works_too() {
        let settings = parse("bind = \"127.0.0.1\"\nport = 8797\n");
        assert_eq!(settings.bind, Some("127.0.0.1".parse().unwrap()));
        assert_eq!(settings.port, Some(8797));
        assert!(settings.token.is_none());
        assert!(settings.allowed_origins.is_empty());
    }

    #[test]
    fn a_bad_bind_is_an_error_with_the_key_named() {
        let dir = std::env::temp_dir().join(format!("cfg-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.toml");
        std::fs::write(&path, "bind = \"не-адрес\"\n").unwrap();
        let error = Settings::from_file(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(error.contains("bind"), "{error}");
        assert!(error.contains("не-адрес"), "{error}");
    }

    #[test]
    fn a_port_out_of_range_is_refused() {
        let dir = std::env::temp_dir().join(format!("cfg-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("port.toml");
        std::fs::write(&path, "port = 70000\n").unwrap();
        let error = Settings::from_file(&path).unwrap_err();
        std::fs::remove_file(&path).ok();
        assert!(error.contains("65535"), "{error}");
    }

    #[test]
    fn network_mode_without_a_token_is_refused_with_a_readable_text() {
        let settings = Settings { bind: Some("0.0.0.0".parse().unwrap()), token: None, ..Settings::default() };
        let error = settings.check().unwrap_err();
        assert!(error.contains("токен"), "{error}");
        assert!(error.contains(CONFIG_FILE), "{error}");
    }

    #[test]
    fn loopback_needs_no_token() {
        let settings = Settings { bind: Some("127.0.0.1".parse().unwrap()), token: None, ..Settings::default() };
        assert!(settings.check().is_ok());
        assert_eq!(settings.is_network().unwrap(), false);
    }
}
