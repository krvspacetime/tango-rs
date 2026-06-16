use std::path::{Path, PathBuf};

pub struct AppConfig {
    db_username: String,
    db_password: String, // Fixed typo: db_passwrod -> db_password
    db_name: String,
    db_host: String,
    db_port: u16,
    yt_dlp: PathBuf,
}

impl AppConfig {
    pub fn load() -> anyhow::Result<Self> {
        dotenvy::dotenv().map_err(|e| anyhow::anyhow!("Failed to load .env file: {e}"))?;

        let db_password = std::env::var("DB_PASSWORD")
            .map_err(|_| anyhow::anyhow!("Missing DB_PASSWORD in environment or .env file"))?;
        let db_username = std::env::var("DB_USERNAME")
            .map_err(|_| anyhow::anyhow!("Missing DB_USERNAME in environment or .env file"))?;
        let db_name = std::env::var("DB_NAME")
            .map_err(|_| anyhow::anyhow!("Missing DB_NAME in environment or .env file"))?;
        let db_host = std::env::var("DB_HOST").unwrap_or_else(|_| "localhost".to_string());

        let db_port_str = std::env::var("DB_PORT").unwrap_or_else(|_| "5432".to_string());
        let db_port = db_port_str.parse::<u16>().map_err(|e| {
            anyhow::anyhow!("Invalid DB_PORT '{}' in environment: {}", db_port_str, e)
        })?;

        let yt_dlp_path = resolve_ytdlp().unwrap_or_else(|_| PathBuf::from("yt-dlp.exe"));

        Ok(Self {
            db_username,
            db_password,
            db_name,
            db_host,
            db_port,
            yt_dlp: yt_dlp_path,
        })
    }

    pub fn db_username(&self) -> &str {
        &self.db_username
    }

    pub fn db_password(&self) -> &str {
        &self.db_password
    }

    pub fn db_name(&self) -> &str {
        &self.db_name
    }

    pub fn db_port(&self) -> u16 {
        self.db_port
    }

    pub fn db_host(&self) -> &str {
        &self.db_host
    }

    pub fn postgres_connection_string(&self) -> String {
        // Fallback to DATABASE_URL override if present
        if let Ok(url) = std::env::var("DATABASE_URL") {
            return url;
        }
        format!(
            "postgres://{}:{}@{}:{}/{}",
            self.db_username, self.db_password, self.db_host, self.db_port, self.db_name
        )
    }

    pub fn yt_dlp(&self) -> &Path {
        &self.yt_dlp
    }
}

fn resolve_ytdlp() -> anyhow::Result<PathBuf> {
    let path_str = std::env::var("YTDLP_PATH").unwrap_or_else(|_| "yt-dlp.exe".to_string());
    let path = Path::new(&path_str);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    anyhow::ensure!(
        resolved.exists(),
        "yt-dlp not found at: {}",
        resolved.display()
    );
    Ok(resolved)
}
