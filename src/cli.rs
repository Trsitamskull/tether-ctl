use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "tetherctl",
    version,
    about = "Administrador multiplataforma de túneles SSH locales e inversos con TUI interactiva, control remoto de endpoints, ciclo de vida cloud y watchdog",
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
    /// Wizard interactivo guiado para generar un archivo tether.toml validado
    Init {
        /// Ruta del archivo de configuración a crear
        #[arg(long, default_value = "tether.toml")]
        out: PathBuf,
    },

    /// Limpia archivos locales de estado y logs antiguos (no toca instancias cloud)
    Clean {
        /// Nombre del perfil a limpiar en state/
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Limpia todo el directorio local de estado y logs
        #[arg(long)]
        all: bool,

        /// Confirmación no interactiva
        #[arg(long)]
        yes: bool,
    },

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

    /// Adjunta un perfil local (-L) verificando antes que el remoto esté empujando el túnel en el VPS
    Attach {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Reintenta hasta que el endpoint remoto esté activo en <vps>:<remote_bind>
        #[arg(long)]
        wait: bool,

        /// Timeout máximo de espera en segundos cuando se usa --wait
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },

    /// Ejecuta diagnóstico preflight (DNS, TCP, banner SSH, llave, known_hosts, health_url y cloud)
    Doctor {
        /// Nombre del perfil en tether.toml
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Valida configuración, llaves y rutas locales sin probar red ni VPS (pre-entrega)
        #[arg(long, alias = "offline")]
        skip_network: bool,

        /// Imprime el resultado en JSON
        #[arg(long)]
        json: bool,
    },

    /// Ejecuta el daemon de control JSON-RPC del endpoint y mantiene canal -R al VPS
    Agent,

    /// Captura, consulta, exporta o importa snapshots diagnósticos offline (salvavidas)
    Diag {
        #[command(subcommand)]
        action: DiagCommands,
    },

    /// Controla un endpoint remoto a través del canal SSH del VPS
    Remote {
        /// Endpoint configurado en [endpoints.<nombre>] (por defecto usa profile.remote_agent)
        #[arg(short, long)]
        endpoint: Option<String>,

        /// Perfil objetivo en el endpoint remoto
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        #[command(subcommand)]
        action: RemoteCommands,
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

        /// Identificador de prueba opcional para la fila de registro_pruebas.md (ej. PRU-001)
        #[arg(long)]
        pru_id: Option<String>,
    },

    /// Instala el túnel, el cloud watchdog o el agente de control como servicio persistente
    InstallService {
        /// Nombre del perfil en tether.toml (no requerido con --agent)
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Instala a nivel de sistema (requiere root/Administrador); por defecto es por usuario
        #[arg(long)]
        system: bool,

        /// Instala el servicio de cloud watchdog
        #[arg(long, conflicts_with = "agent")]
        watchdog: bool,

        /// Instala el servicio del agente de control (`tetherctl agent`)
        #[arg(long, conflicts_with = "watchdog")]
        agent: bool,

        /// Muestra la definición generada sin instalarla
        #[arg(long)]
        dry_run: bool,
    },

    /// Detiene y elimina el servicio persistente del perfil (o del agente)
    UninstallService {
        /// Nombre del perfil en tether.toml (no requerido con --agent)
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,

        /// Elimina la instalación a nivel de sistema
        #[arg(long)]
        system: bool,

        /// Desinstala el servicio de cloud watchdog
        #[arg(long, conflicts_with = "agent")]
        watchdog: bool,

        /// Desinstala el servicio del agente de control (`tetherctl agent`)
        #[arg(long, conflicts_with = "watchdog")]
        agent: bool,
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
pub enum RemoteCommands {
    /// Lista endpoints remotos configurados en [endpoints.<nombre>]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Consulta el estado remoto de perfiles y agente
    Status {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inicia el túnel de un perfil en el endpoint remoto
    Start {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Detiene el túnel de un perfil en el endpoint remoto
    Stop {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Ejecuta health check HTTP local en el endpoint remoto
    Health {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Obtiene las últimas N líneas sanitizadas del log remoto
    Logs {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(long, default_value_t = 50)]
        tail: u64,
        #[arg(long)]
        json: bool,
    },
    /// Solicita el reporte técnico remoto (Markdown + JSON)
    Report {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        pru_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Actualiza ssh_host (y opcionalmente ssh_port) en el tether.toml del endpoint remoto
    SetHost {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        host: String,
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        json: bool,
    },
    /// Destruye la instancia cloud desde el endpoint remoto (requiere allow_remote_destroy = true)
    DestroyCloud {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Ejecuta diagnóstico preflight doctor DENTRO del endpoint remoto
    Doctor {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Consulta/captura snapshots diagnósticos en el endpoint remoto o descarga el paquete (`diag pull`)
    Diag {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        latest: bool,
        #[arg(long)]
        collect: bool,
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        sub: Option<RemoteDiagSubcommands>,
    },
    /// Prueba conectividad TCP/HTTP contra el destino interno configurado en el endpoint remoto
    ProbeTarget {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Resume red local (enlace, DHCP, rutas, DNS y salto al VPS) del endpoint remoto
    Network {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Recarga tether.toml en el endpoint remoto y reinicia sus workers (requiere allow_remote_admin = true)
    ReloadConfig {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Actualiza local_bind de un perfil en el endpoint remoto y reinicia su túnel (requiere allow_remote_admin = true)
    SetLocalBind {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        bind: String,
        #[arg(long)]
        health_url: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Modifica una clave permitida de remote_admin_allowlist en el endpoint remoto (requiere allow_remote_admin = true)
    SetProfileOption {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        key: String,
        #[arg(long)]
        value: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Reinicia el worker del perfil en el endpoint remoto (requiere allow_remote_admin = true)
    RestartProfile {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Recarga y reconecta el canal de control del agente remoto (requiere allow_remote_admin = true)
    RestartAgent {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Instala el servicio persistente en el endpoint remoto (requiere allow_remote_admin = true)
    InstallService {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        agent: bool,
        #[arg(long)]
        system: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Desinstala el servicio persistente en el endpoint remoto (requiere allow_remote_admin = true)
    UninstallService {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        #[arg(long)]
        agent: bool,
        #[arg(long)]
        system: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Elimina entradas antiguas de known_hosts en el endpoint remoto para un host (requiere allow_remote_admin = true)
    ForgetHostKey {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(long)]
        host: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum RemoteDiagSubcommands {
    /// Descarga el paquete tar.gz de diagnóstico remoto y lo extrae en --out
    Pull {
        #[arg(short, long)]
        endpoint: Option<String>,
        #[arg(short, long)]
        profile: Option<String>,
        /// Directorio de salida local
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum DiagCommands {
    /// Captura un snapshot diagnóstico local completo (funciona sin red)
    Collect {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
        #[arg(long, default_value = "manual")]
        reason: String,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Muestra el resumen tipo doctor del último snapshot diagnóstico local
    Show {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
        #[arg(long)]
        latest: bool,
        #[arg(long)]
        json: bool,
    },
    /// Empaqueta snapshots, estado, logs sanitizados, README.txt y SHA256SUMS (.tar.gz o .zip)
    Export {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Importa y verifica checksums de un paquete exportado (.tar.gz o .zip)
    Import {
        #[arg(long = "in")]
        in_path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Borra snapshots diagnósticos locales en state/diag/
    Clear {
        #[arg(short, long, env = "TETHER_PROFILE")]
        profile: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        yes: bool,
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

    /// Destruye instancias huérfanas del proveedor que coincidan con el prefijo y no estén en estado local
    Reap {
        /// Prefijo de label a limpiar (ej. tether)
        #[arg(long)]
        prefix: Option<String>,

        /// Ejecuta la destrucción sin confirmación interactiva (sin --yes muestra vista previa)
        #[arg(long)]
        yes: bool,

        #[arg(long)]
        json: bool,
    },

    /// Vigila cada 5 minutos el TTL y max_cost_usd del perfil destruyendo instancias expiradas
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
