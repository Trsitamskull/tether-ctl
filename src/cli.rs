use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "tetherctl",
    version,
    about = "Administrador multiplataforma de túneles SSH locales e inversos con TUI interactiva, ciclo de vida cloud y watchdog",
    propagate_version = true
)]
pub struct Cli {
    /// Ruta alternativa al archivo de configuración TOML
    #[arg(long, global = true, env = "TETHER_CONFIG", default_value = "tether.toml")]
    pub config: PathBuf,

    /// Nivel de logging (error, warn, info, debug, trace)
    #[arg(long, global = true, env = "TETHER_LOG", default_value = "info")]
    pub log: String,

    /// Desactiva la interfaz TUI cuando se invoca sin subcomando y muestra tabla plana
    #[arg(long, global = true)]
    pub no_tui: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Abre la interfaz TUI interactiva a pantalla completa
    Tui {
        /// Filtrar por un único perfil
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Intervalo de refresco en segundos
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=300))]
        refresh_secs: u64,
    },

    /// Levanta y supervisa el túnel SSH definido en un perfil
    Up {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
    },

    /// Muestra el estado de los perfiles configurados (o tablero TUI con --tui)
    Status {
        /// Inicia la interfaz TUI interactiva con refresco periódico
        #[arg(long)]
        tui: bool,

        /// Imprime el estado en JSON
        #[arg(long)]
        json: bool,

        /// Filtrar por un único perfil
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Intervalo de refresco en segundos para --tui
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(1..=300))]
        refresh_secs: u64,
    },

    /// Ejecuta una verificación HTTP local contra el puerto del túnel
    Health {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Imprime el resultado en JSON
        #[arg(long)]
        json: bool,
    },

    /// Genera reportes técnicos sanitizados en Markdown y/o JSON
    Report {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Ruta de salida para el reporte Markdown
        #[arg(long)]
        out: Option<PathBuf>,

        /// Ruta de salida para el reporte JSON
        #[arg(long)]
        json: Option<PathBuf>,

        /// Usa solo el último estado cacheado sin ejecutar un health check en vivo
        #[arg(long)]
        no_probe: bool,
    },

    /// Instala el túnel o el cloud watchdog como servicio persistente (systemd / Task Scheduler)
    InstallService {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Instala a nivel de sistema (requiere root/Administrador); por defecto es por usuario
        #[arg(long)]
        system: bool,

        /// Instala el servicio de cloud watchdog (en lugar del servicio de túnel)
        #[arg(long)]
        watchdog: bool,

        /// Muestra la definición generada sin instalarla
        #[arg(long)]
        dry_run: bool,
    },

    /// Detiene y elimina el servicio persistente del perfil
    UninstallService {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Elimina la instalación a nivel de sistema
        #[arg(long)]
        system: bool,

        /// Desinstala el servicio de cloud watchdog
        #[arg(long)]
        watchdog: bool,
    },

    /// Gestión automática del ciclo de vida de instancias cloud (Vultr API v2)
    Cloud {
        #[command(subcommand)]
        action: CloudCommands,
    },

    /// Orquestación de sesiones completas (instancia cloud + túnel + health check)
    Session {
        #[command(subcommand)]
        action: SessionCommands,
    },

    /// Proceso interno del worker SSH ejecutado por el supervisor
    #[command(name = "_worker", hide = true)]
    Worker {
        #[arg(long)]
        profile: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum CloudCommands {
    /// Crea y aprovisiona una instancia cloud con cloud-init endurecido y espera a SSH
    Create {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Sobreescribe el TTL en horas (0 = persistente)
        #[arg(long)]
        ttl: Option<u64>,
    },

    /// Destruye la instancia cloud del perfil y limpia su estado local
    Destroy {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Confirmación no interactiva para scripts/agentes
        #[arg(long)]
        yes: bool,

        /// Fuerza la detención de túneles activos antes de destruir
        #[arg(long)]
        force: bool,
    },

    /// Destruye y vuelve a crear la instancia en un solo paso devolviendo la nueva IP
    Recreate {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Confirmación no interactiva
        #[arg(long)]
        yes: bool,
    },

    /// Muestra el estado, uptime, TTL restante y costo estimado de instancias cloud locales
    Status {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        #[arg(long)]
        json: bool,
    },

    /// Reconstruye el estado local a partir de una instancia existente en el proveedor
    Adopt {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        #[arg(long)]
        instance_id: String,
    },

    /// Lista instancias en el proveedor filtradas por el label_prefix del perfil
    List {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        #[arg(long)]
        json: bool,
    },

    /// Vigila cada 5 minutos el TTL del perfil y destruye instancias efímeras expiradas
    Watchdog {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
    },

    /// Actualiza el registro DuckDNS del perfil con la IP de la instancia cloud activa
    UpdateDns {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionCommands {
    /// Crea instancia si hace falta, levanta túnel y ejecuta health check
    Start {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Recrea la instancia cloud desde cero antes de abrir el túnel
        #[arg(long)]
        fresh: bool,

        /// Sobreescribe el TTL en horas (0 = persistente)
        #[arg(long)]
        ttl: Option<u64>,

        /// Imprime el resumen en JSON
        #[arg(long)]
        json: bool,
    },

    /// Detiene el túnel y opcionalmente destruye la instancia cloud
    Stop {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Destruye también la instancia cloud asociada
        #[arg(long)]
        destroy: bool,
    },
}
