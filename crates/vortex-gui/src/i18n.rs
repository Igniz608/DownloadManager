use vortex_core::model::{AppLanguage, DownloadStatus, FileCategory, OnAllCompleteAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLang {
    PtBr,
    En,
    Es,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

pub fn detect_system_language() -> ResolvedLang {
    #[cfg(windows)]
    {
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        let primary = lang_id & 0x03FF;
        return match primary {
            0x16 => ResolvedLang::PtBr, // LANG_PORTUGUESE
            0x0A => ResolvedLang::Es,   // LANG_SPANISH
            _ => ResolvedLang::En,
        };
    }

    #[cfg(not(windows))]
    {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let lower = val.trim().to_ascii_lowercase();
                if lower.starts_with("pt") {
                    return ResolvedLang::PtBr;
                }
                if lower.starts_with("es") {
                    return ResolvedLang::Es;
                }
                if !lower.is_empty() {
                    return ResolvedLang::En;
                }
            }
        }
        ResolvedLang::En
    }
}

pub fn resolve_language(pref: AppLanguage) -> ResolvedLang {
    match pref {
        AppLanguage::System => detect_system_language(),
        AppLanguage::PtBr => ResolvedLang::PtBr,
        AppLanguage::En => ResolvedLang::En,
        AppLanguage::Es => ResolvedLang::Es,
    }
}

pub fn language_option_label(pref: AppLanguage, resolved_sys: ResolvedLang) -> String {
    match pref {
        AppLanguage::System => match resolved_sys {
            ResolvedLang::PtBr => "Sistema (PT-BR)".to_string(),
            ResolvedLang::En => "System (EN)".to_string(),
            ResolvedLang::Es => "Sistema (ES)".to_string(),
        },
        AppLanguage::PtBr => "Português (BR)".to_string(),
        AppLanguage::En => "English".to_string(),
        AppLanguage::Es => "Español".to_string(),
    }
}

pub fn language_short_code(pref: AppLanguage, resolved: ResolvedLang) -> &'static str {
    match pref {
        AppLanguage::System => match resolved {
            ResolvedLang::PtBr => "Auto (PT)",
            ResolvedLang::En => "Auto (EN)",
            ResolvedLang::Es => "Auto (ES)",
        },
        AppLanguage::PtBr => "PT-BR",
        AppLanguage::En => "EN",
        AppLanguage::Es => "ES",
    }
}

pub fn tr_category(lang: ResolvedLang, cat: FileCategory) -> &'static str {
    match lang {
        ResolvedLang::PtBr => cat.label(),
        ResolvedLang::En => match cat {
            FileCategory::Video => "Videos",
            FileCategory::Audio => "Audio",
            FileCategory::Archive => "Archives",
            FileCategory::Program => "Programs",
            FileCategory::Document => "Documents",
            FileCategory::Image => "Images",
            FileCategory::Torrent => "Torrents",
            FileCategory::Other => "Other",
        },
        ResolvedLang::Es => match cat {
            FileCategory::Video => "Videos",
            FileCategory::Audio => "Audio",
            FileCategory::Archive => "Comprimidos",
            FileCategory::Program => "Programas",
            FileCategory::Document => "Documentos",
            FileCategory::Image => "Imágenes",
            FileCategory::Torrent => "Torrents",
            FileCategory::Other => "Otros",
        },
    }
}

pub fn tr_status(lang: ResolvedLang, status: &DownloadStatus) -> &'static str {
    match lang {
        ResolvedLang::PtBr => match status {
            DownloadStatus::Probing => "Analisando",
            DownloadStatus::Queued => "Na fila",
            DownloadStatus::Downloading => "Baixando",
            DownloadStatus::Paused => "Pausado",
            DownloadStatus::Merging => "Mesclando",
            DownloadStatus::Extracting => "Extraindo",
            DownloadStatus::Seeding => "Semeando",
            DownloadStatus::Completed => "Concluído",
            DownloadStatus::Failed(_) => "Erro",
        },
        ResolvedLang::En => match status {
            DownloadStatus::Probing => "Probing",
            DownloadStatus::Queued => "Queued",
            DownloadStatus::Downloading => "Downloading",
            DownloadStatus::Paused => "Paused",
            DownloadStatus::Merging => "Merging",
            DownloadStatus::Extracting => "Extracting",
            DownloadStatus::Seeding => "Seeding",
            DownloadStatus::Completed => "Completed",
            DownloadStatus::Failed(_) => "Failed",
        },
        ResolvedLang::Es => match status {
            DownloadStatus::Probing => "Analizando",
            DownloadStatus::Queued => "En cola",
            DownloadStatus::Downloading => "Descargando",
            DownloadStatus::Paused => "Pausado",
            DownloadStatus::Merging => "Combinando",
            DownloadStatus::Extracting => "Extrayendo",
            DownloadStatus::Seeding => "Compartiendo",
            DownloadStatus::Completed => "Completado",
            DownloadStatus::Failed(_) => "Error",
        },
    }
}

pub fn tr_priority(lang: ResolvedLang, priority: i32) -> &'static str {
    match lang {
        ResolvedLang::PtBr => match priority {
            p if p <= -1 => "Baixa",
            0 => "Normal",
            1 => "Alta",
            _ => "Urgente",
        },
        ResolvedLang::En => match priority {
            p if p <= -1 => "Low",
            0 => "Normal",
            1 => "High",
            _ => "Urgent",
        },
        ResolvedLang::Es => match priority {
            p if p <= -1 => "Baja",
            0 => "Normal",
            1 => "Alta",
            _ => "Urgente",
        },
    }
}

pub fn tr_on_all_complete(lang: ResolvedLang, action: OnAllCompleteAction) -> &'static str {
    match (lang, action) {
        (ResolvedLang::PtBr, OnAllCompleteAction::None) => "Nenhuma",
        (ResolvedLang::En, OnAllCompleteAction::None) => "None",
        (ResolvedLang::Es, OnAllCompleteAction::None) => "Ninguna",
        (ResolvedLang::PtBr, OnAllCompleteAction::CloseApp) => "Fechar VortexDL",
        (ResolvedLang::En, OnAllCompleteAction::CloseApp) => "Close VortexDL",
        (ResolvedLang::Es, OnAllCompleteAction::CloseApp) => "Cerrar VortexDL",
        (ResolvedLang::PtBr, OnAllCompleteAction::Sleep) => "Suspender",
        (ResolvedLang::En, OnAllCompleteAction::Sleep) => "Sleep",
        (ResolvedLang::Es, OnAllCompleteAction::Sleep) => "Suspender",
        (ResolvedLang::PtBr, OnAllCompleteAction::Hibernate) => "Hibernar",
        (ResolvedLang::En, OnAllCompleteAction::Hibernate) => "Hibernate",
        (ResolvedLang::Es, OnAllCompleteAction::Hibernate) => "Hibernar",
        (ResolvedLang::PtBr, OnAllCompleteAction::Restart) => "Reiniciar PC",
        (ResolvedLang::En, OnAllCompleteAction::Restart) => "Restart PC",
        (ResolvedLang::Es, OnAllCompleteAction::Restart) => "Reiniciar PC",
        (ResolvedLang::PtBr, OnAllCompleteAction::Shutdown) => "Desligar PC",
        (ResolvedLang::En, OnAllCompleteAction::Shutdown) => "Shut Down PC",
        (ResolvedLang::Es, OnAllCompleteAction::Shutdown) => "Apagar PC",
    }
}

pub fn tr(lang: ResolvedLang, pt: &'static str) -> &'static str {
    if lang == ResolvedLang::PtBr {
        return pt;
    }

    match (lang, pt) {
        // Top bar & actions
        (ResolvedLang::En, "+ URL") => "+ URL",
        (ResolvedLang::Es, "+ URL") => "+ URL",
        (ResolvedLang::En, "+ Torrent") => "+ Torrent",
        (ResolvedLang::Es, "+ Torrent") => "+ Torrent",
        (ResolvedLang::En, "+ Novo Download") => "+ New Download",
        (ResolvedLang::Es, "+ Novo Download") => "+ Nueva Descarga",
        (ResolvedLang::En, "+ Download") => "+ Download",
        (ResolvedLang::Es, "+ Download") => "+ Descarga",
        (ResolvedLang::En, "Comprimir Vídeo") => "Compress Video",
        (ResolvedLang::Es, "Comprimir Vídeo") => "Comprimir Video",
        (ResolvedLang::En, "Comprimir") => "Compress",
        (ResolvedLang::Es, "Comprimir") => "Comprimir",
        (ResolvedLang::En, "Comprimir vídeo") => "Compress video",
        (ResolvedLang::Es, "Comprimir vídeo") => "Comprimir video",
        (ResolvedLang::En, "Pausar") => "Pause",
        (ResolvedLang::Es, "Pausar") => "Pausar",
        (ResolvedLang::En, "Retomar") => "Resume",
        (ResolvedLang::Es, "Retomar") => "Reanudar",
        (ResolvedLang::En, "Pausar todos os downloads") => "Pause all downloads",
        (ResolvedLang::Es, "Pausar todos os downloads") => "Pausar todas las descargas",
        (ResolvedLang::En, "Retomar todos os downloads") => "Resume all downloads",
        (ResolvedLang::Es, "Retomar todos os downloads") => "Reanudar todas las descargas",
        (ResolvedLang::En, "Adicionar novo download HTTP/HTTPS ou Magnet") => {
            "Add new HTTP/HTTPS or Magnet download"
        }
        (ResolvedLang::Es, "Adicionar novo download HTTP/HTTPS ou Magnet") => {
            "Añadir nueva descarga HTTP/HTTPS o Magnet"
        }
        (ResolvedLang::En, "Adicionar Torrent ou Magnet") => "Add Torrent or Magnet",
        (ResolvedLang::Es, "Adicionar Torrent ou Magnet") => "Añadir Torrent o Magnet",
        (ResolvedLang::En, "Limite") => "Limit",
        (ResolvedLang::Es, "Limite") => "Límite",
        (ResolvedLang::En, "Limite: Ilimitado") => "Limit: Unlimited",
        (ResolvedLang::Es, "Limite: Ilimitado") => "Límite: Ilimitado",
        (ResolvedLang::En, "Ilimitado") => "Unlimited",
        (ResolvedLang::Es, "Ilimitado") => "Ilimitado",
        (ResolvedLang::En, "Tema") => "Theme",
        (ResolvedLang::Es, "Tema") => "Tema",
        (ResolvedLang::En, "Estilo") => "Style",
        (ResolvedLang::Es, "Estilo") => "Estilo",
        (ResolvedLang::En, "Idioma") => "Language",
        (ResolvedLang::Es, "Idioma") => "Idioma",
        (ResolvedLang::En, "Reiniciar") => "Restart",
        (ResolvedLang::Es, "Reiniciar") => "Reiniciar",

        // Sidebar
        (ResolvedLang::En, "BIBLIOTECA") => "LIBRARY",
        (ResolvedLang::Es, "BIBLIOTECA") => "BIBLIOTECA",
        (ResolvedLang::En, "SISTEMA") => "SYSTEM",
        (ResolvedLang::Es, "SISTEMA") => "SISTEMA",
        (ResolvedLang::En, "Todos") => "All",
        (ResolvedLang::Es, "Todos") => "Todos",
        (ResolvedLang::En, "Todos os Downloads") => "All Downloads",
        (ResolvedLang::Es, "Todos os Downloads") => "Todas las Descargas",
        (ResolvedLang::En, "Ativos") => "Active",
        (ResolvedLang::Es, "Ativos") => "Activos",
        (ResolvedLang::En, "Concluídos") => "Completed",
        (ResolvedLang::Es, "Concluídos") => "Completados",
        (ResolvedLang::En, "Multi-Parte") => "Multi-Part",
        (ResolvedLang::Es, "Multi-Parte") => "Multiparte",
        (ResolvedLang::En, "Pacotes Multi-Parte") => "Multi-Part Packages",
        (ResolvedLang::Es, "Pacotes Multi-Parte") => "Paquetes Multiparte",
        (ResolvedLang::En, "Mídia") => "Media",
        (ResolvedLang::Es, "Mídia") => "Multimedia",
        (ResolvedLang::En, "Vídeos & Mídias") => "Videos & Media",
        (ResolvedLang::Es, "Vídeos & Mídias") => "Videos y Multimedia",
        (ResolvedLang::En, "Torrents") => "Torrents",
        (ResolvedLang::Es, "Torrents") => "Torrents",
        (ResolvedLang::En, "Grabber") => "Grabber",
        (ResolvedLang::Es, "Grabber") => "Capturador",
        (ResolvedLang::En, "Extratores") => "Extractors",
        (ResolvedLang::Es, "Extratores") => "Extractores",
        (ResolvedLang::En, "Extratores & Plugins") => "Extractors & Plugins",
        (ResolvedLang::Es, "Extratores & Plugins") => "Extractores y Plugins",
        (ResolvedLang::En, "Extensão") => "Extension",
        (ResolvedLang::Es, "Extensão") => "Extensión",
        (ResolvedLang::En, "Extensão Navegador") => "Browser Extension",
        (ResolvedLang::Es, "Extensão Navegador") => "Extensión del Navegador",
        (ResolvedLang::En, "Temas") => "Themes",
        (ResolvedLang::Es, "Temas") => "Temas",
        (ResolvedLang::En, "Personalizar Tema") => "Customize Theme",
        (ResolvedLang::Es, "Personalizar Tema") => "Personalizar Tema",
        (ResolvedLang::En, "Ajustes") => "Settings",
        (ResolvedLang::Es, "Ajustes") => "Ajustes",
        (ResolvedLang::En, "Configurações") => "Settings",
        (ResolvedLang::Es, "Configurações") => "Configuración",
        (ResolvedLang::En, "Diagnóstico") => "Diagnostics",
        (ResolvedLang::Es, "Diagnóstico") => "Diagnóstico",
        (ResolvedLang::En, "Enviar Diagnóstico (GitHub Issue anônimo)") => {
            "Send Diagnostics (anonymous GitHub Issue)"
        }
        (ResolvedLang::Es, "Enviar Diagnóstico (GitHub Issue anônimo)") => {
            "Enviar Diagnóstico (Issue anónimo en GitHub)"
        }
        (ResolvedLang::En, "Enviar relatório técnico 100% anônimo via GitHub Issue") => {
            "Send 100% anonymous technical report via GitHub Issue"
        }
        (ResolvedLang::Es, "Enviar relatório técnico 100% anônimo via GitHub Issue") => {
            "Enviar informe técnico 100% anónimo vía GitHub Issue"
        }
        (ResolvedLang::En, "Verificar atualização") => "Check for updates",
        (ResolvedLang::Es, "Verificar atualização") => "Buscar actualizaciones",
        (ResolvedLang::En, "Verificar Atualização") => "Check for Updates",
        (ResolvedLang::Es, "Verificar Atualização") => "Buscar Actualizaciones",
        (ResolvedLang::En, "Verificando...") => "Checking...",
        (ResolvedLang::Es, "Verificando...") => "Buscando...",
        (ResolvedLang::En, "Atualizando...") => "Updating...",
        (ResolvedLang::Es, "Atualizando...") => "Actualizando...",
        (ResolvedLang::En, "Recolher barra lateral") => "Collapse sidebar",
        (ResolvedLang::Es, "Recolher barra lateral") => "Contraer barra lateral",
        (ResolvedLang::En, "Expandir barra lateral") => "Expand sidebar",
        (ResolvedLang::Es, "Expandir barra lateral") => "Expandir barra lateral",

        // Downloads view, filters & cards
        (ResolvedLang::En, "Buscar...") => "Search...",
        (ResolvedLang::Es, "Buscar...") => "Buscar...",
        (ResolvedLang::En, "Filtrar por nome ou URL...") => "Filter by name or URL...",
        (ResolvedLang::Es, "Filtrar por nome ou URL...") => "Filtrar por nombre o URL...",
        (ResolvedLang::En, "Todas") => "All",
        (ResolvedLang::Es, "Todas") => "Todas",
        (ResolvedLang::En, "Nenhum download") => "No downloads",
        (ResolvedLang::Es, "Nenhum download") => "Sin descargas",
        (
            ResolvedLang::En,
            "Clique em '+ Novo Download', arraste um .torrent para a janela ou use o LinkGrabber para pacotes em várias partes.",
        ) => "Click '+ New Download', drag a .torrent into the window, or use LinkGrabber for multi-part packages.",
        (
            ResolvedLang::Es,
            "Clique em '+ Novo Download', arraste um .torrent para a janela ou use o LinkGrabber para pacotes em várias partes.",
        ) => "Haz clic en '+ Nueva Descarga', arrastra un .torrent a la ventana o usa el Capturador para paquetes multiparte.",
        (ResolvedLang::En, "Selecionar para ações em lote") => "Select for batch actions",
        (ResolvedLang::Es, "Selecionar para ações em lote") => "Seleccionar para acciones en lote",
        (ResolvedLang::En, "Excluir da lista e do disco") => "Delete from list and disk",
        (ResolvedLang::Es, "Excluir da lista e do disco") => "Eliminar de la lista y del disco",
        (ResolvedLang::En, "Remover da lista (mantém arquivo)") => "Remove from list (keeps file)",
        (ResolvedLang::Es, "Remover da lista (mantém arquivo)") => {
            "Quitar de la lista (mantiene archivo)"
        }
        (ResolvedLang::En, "Abrir pasta") => "Open folder",
        (ResolvedLang::Es, "Abrir pasta") => "Abrir carpeta",
        (ResolvedLang::En, "Abrir arquivo") => "Open file",
        (ResolvedLang::Es, "Abrir arquivo") => "Abrir archivo",
        (ResolvedLang::En, "Abrir") => "Open",
        (ResolvedLang::Es, "Abrir") => "Abrir",
        (ResolvedLang::En, "Pasta") => "Folder",
        (ResolvedLang::Es, "Pasta") => "Carpeta",
        (ResolvedLang::En, "Remover") => "Remove",
        (ResolvedLang::Es, "Remover") => "Quitar",
        (ResolvedLang::En, "Excluir") => "Delete",
        (ResolvedLang::Es, "Excluir") => "Eliminar",
        (ResolvedLang::En, "Extrair arquivo") => "Extract archive",
        (ResolvedLang::Es, "Extrair arquivo") => "Extraer archivo",
        (ResolvedLang::En, "Extrair após finalizar: Ativado (clique para desativar)") => {
            "Extract after finish: Enabled (click to disable)"
        }
        (ResolvedLang::Es, "Extrair após finalizar: Ativado (clique para desativar)") => {
            "Extraer al finalizar: Activado (clic para desactivar)"
        }
        (ResolvedLang::En, "Extrair após finalizar: Desativado (clique para ativar)") => {
            "Extract after finish: Disabled (click to enable)"
        }
        (ResolvedLang::Es, "Extrair após finalizar: Desativado (clique para ativar)") => {
            "Extraer al finalizar: Desactivado (clic para activar)"
        }
        (ResolvedLang::En, "Definir ou alterar senha de extração") => {
            "Set or change extraction password"
        }
        (ResolvedLang::Es, "Definir ou alterar senha de extração") => {
            "Definir o cambiar contraseña de extracción"
        }
        (ResolvedLang::En, "Arraste para enviar ou copiar o arquivo") => {
            "Drag to send or copy this file"
        }
        (ResolvedLang::Es, "Arraste para enviar ou copiar o arquivo") => {
            "Arrastra para enviar o copiar este archivo"
        }
        (ResolvedLang::En, "Abrir com...") => "Open with...",
        (ResolvedLang::Es, "Abrir com...") => "Abrir con...",
        (ResolvedLang::En, "Imprimir") => "Print",
        (ResolvedLang::Es, "Imprimir") => "Imprimir",
        (ResolvedLang::En, "Mostrar na pasta") => "Show in folder",
        (ResolvedLang::Es, "Mostrar na pasta") => "Mostrar en carpeta",
        (ResolvedLang::En, "Copiar caminho") => "Copy path",
        (ResolvedLang::Es, "Copiar caminho") => "Copiar ruta",
        (ResolvedLang::En, "Copiar URL") => "Copy URL",
        (ResolvedLang::Es, "Copiar URL") => "Copiar URL",
        (ResolvedLang::En, "Propriedades") => "Properties",
        (ResolvedLang::Es, "Propriedades") => "Propiedades",
        (ResolvedLang::En, "Copiar arquivo (Ctrl+C)") => "Copy file (Ctrl+C)",
        (ResolvedLang::Es, "Copiar arquivo (Ctrl+C)") => "Copiar archivo (Ctrl+C)",
        (ResolvedLang::En, "Recortar arquivo (Ctrl+X)") => "Cut file (Ctrl+X)",
        (ResolvedLang::Es, "Recortar arquivo (Ctrl+X)") => "Cortar archivo (Ctrl+X)",
        (ResolvedLang::En, "Extrair") => "Extract",
        (ResolvedLang::Es, "Extrair") => "Extraer",
        (ResolvedLang::En, "Informar Senha") => "Enter Password",
        (ResolvedLang::Es, "Informar Senha") => "Ingresar Contraseña",
        (ResolvedLang::En, "Limpar") => "Clear",
        (ResolvedLang::Es, "Limpar") => "Limpiar",
        (ResolvedLang::En, "Cancelar") => "Cancel",
        (ResolvedLang::Es, "Cancelar") => "Cancelar",
        (ResolvedLang::En, "Excluir do Disco") => "Delete from Disk",
        (ResolvedLang::Es, "Excluir do Disco") => "Eliminar del Disco",
        (ResolvedLang::En, "Remover só da lista") => "Remove from list only",
        (ResolvedLang::Es, "Remover só da lista") => "Quitar solo de la lista",
        (ResolvedLang::En, "Excluir do disco") => "Delete from disk",
        (ResolvedLang::Es, "Excluir do disco") => "Eliminar del disco",
        (
            ResolvedLang::En,
            "Deseja remover este download e apagar o arquivo do disco?",
        ) => "Do you want to remove this download and delete the file from disk?",
        (
            ResolvedLang::Es,
            "Deseja remover este download e apagar o arquivo do disco?",
        ) => "¿Deseas quitar esta descarga y borrar el archivo del disco?",

        // Settings & sections
        (ResolvedLang::En, "Pasta padrão de downloads:") => "Default download folder:",
        (ResolvedLang::Es, "Pasta padrão de downloads:") => "Carpeta de descargas predeterminada:",
        (ResolvedLang::En, "Organizar por categoria") => "Organize by category",
        (ResolvedLang::Es, "Organizar por categoria") => "Organizar por categoría",
        (ResolvedLang::En, "Motor & Rede") => "Engine & Network",
        (ResolvedLang::Es, "Motor & Rede") => "Motor y Red",
        (ResolvedLang::En, "Conexões por download") => "Connections per download",
        (ResolvedLang::Es, "Conexões por download") => "Conexiones por descarga",
        (ResolvedLang::En, "Downloads simultâneos") => "Concurrent downloads",
        (ResolvedLang::Es, "Downloads simultâneos") => "Descargas simultáneas",
        (ResolvedLang::En, "Extração Automática") => "Automatic Extraction",
        (ResolvedLang::Es, "Extração Automática") => "Extracción Automática",
        (ResolvedLang::En, "Estilo da Interface") => "Interface Style",
        (ResolvedLang::Es, "Estilo da Interface") => "Estilo de la Interfaz",
        (ResolvedLang::En, "Enviar Diagnóstico") => "Send Diagnostics",
        (ResolvedLang::Es, "Enviar Diagnóstico") => "Enviar Diagnóstico",
        (ResolvedLang::En, "Procurar") => "Browse",
        (ResolvedLang::Es, "Procurar") => "Examinar",
        (ResolvedLang::En, "Destino:") => "Destination:",
        (ResolvedLang::Es, "Destino:") => "Destino:",
        (ResolvedLang::En, "Salvar em:") => "Save to:",
        (ResolvedLang::Es, "Salvar em:") => "Guardar en:",
        (ResolvedLang::En, "Analisar Links") => "Analyze Links",
        (ResolvedLang::Es, "Analisar Links") => "Analizar Enlaces",
        (ResolvedLang::En, "Colar da Área de Transferência") => "Paste from Clipboard",
        (ResolvedLang::Es, "Colar da Área de Transferência") => "Pegar del Portapapeles",
        (ResolvedLang::En, "Limpar Lista") => "Clear List",
        (ResolvedLang::Es, "Limpar Lista") => "Limpiar Lista",
        (ResolvedLang::En, "Somente Áudio (MP3)") => "Audio Only (MP3)",
        (ResolvedLang::Es, "Somente Áudio (MP3)") => "Solo Audio (MP3)",
        (ResolvedLang::En, "Analisar Formatos (yt-dlp)") => "Analyze Formats (yt-dlp)",
        (ResolvedLang::Es, "Analisar Formatos (yt-dlp)") => "Analizar Formatos (yt-dlp)",
        (ResolvedLang::En, "Baixar") => "Download",
        (ResolvedLang::Es, "Baixar") => "Descargar",

        // Post-download actions
        (ResolvedLang::En, "Ao concluir") => "On complete",
        (ResolvedLang::Es, "Ao concluir") => "Al finalizar",
        (ResolvedLang::En, "Ação ao finalizar todos os downloads") => {
            "Action when all downloads finish"
        }
        (ResolvedLang::Es, "Ação ao finalizar todos os downloads") => {
            "Acción al finalizar todas las descargas"
        }
        (ResolvedLang::En, "Ação agendada ao finalizar todos os downloads:") => {
            "Scheduled action when all downloads finish:"
        }
        (ResolvedLang::Es, "Ação agendada ao finalizar todos os downloads:") => {
            "Acción programada al finalizar todas las descargas:"
        }
        (ResolvedLang::En, "Executar agora") => "Run now",
        (ResolvedLang::Es, "Executar agora") => "Ejecutar ahora",
        (ResolvedLang::En, "Contagem regressiva — Ação Pós-Download") => {
            "Countdown — Post-Download Action"
        }
        (ResolvedLang::Es, "Contagem regressiva — Ação Pós-Download") => {
            "Cuenta regresiva — Acción Post-Descarga"
        }
        (ResolvedLang::En, "Todos os downloads foram concluídos.") => {
            "All downloads have finished."
        }
        (ResolvedLang::Es, "Todos os downloads foram concluídos.") => {
            "Todas las descargas han finalizado."
        }
        (ResolvedLang::En, "A ação será executada automaticamente em") => {
            "The action will run automatically in"
        }
        (ResolvedLang::Es, "A ação será executada automaticamente em") => {
            "La acción se ejecutará automáticamente en"
        }

        _ => pt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_language_respects_explicit_and_system_preferences() {
        assert_eq!(resolve_language(AppLanguage::PtBr), ResolvedLang::PtBr);
        assert_eq!(resolve_language(AppLanguage::En), ResolvedLang::En);
        assert_eq!(resolve_language(AppLanguage::Es), ResolvedLang::Es);
        let sys = detect_system_language();
        assert_eq!(resolve_language(AppLanguage::System), sys);
    }

    #[test]
    fn translations_cover_english_and_spanish_keys() {
        assert_eq!(tr(ResolvedLang::PtBr, "Configurações"), "Configurações");
        assert_eq!(tr(ResolvedLang::En, "Configurações"), "Settings");
        assert_eq!(tr(ResolvedLang::Es, "Configurações"), "Configuración");
        assert_eq!(tr(ResolvedLang::En, "Organizar por categoria"), "Organize by category");
        assert_eq!(tr(ResolvedLang::Es, "Organizar por categoria"), "Organizar por categoría");
        assert_eq!(tr_category(ResolvedLang::En, FileCategory::Archive), "Archives");
        assert_eq!(tr_category(ResolvedLang::Es, FileCategory::Archive), "Comprimidos");
        assert_eq!(
            tr_status(ResolvedLang::En, &DownloadStatus::Downloading),
            "Downloading"
        );
        assert_eq!(
            tr_status(ResolvedLang::Es, &DownloadStatus::Downloading),
            "Descargando"
        );
        assert_eq!(tr_priority(ResolvedLang::En, 1), "High");
        assert_eq!(tr_priority(ResolvedLang::Es, -1), "Baja");
        assert_eq!(
            tr_on_all_complete(ResolvedLang::PtBr, OnAllCompleteAction::Shutdown),
            "Desligar PC"
        );
        assert_eq!(
            tr_on_all_complete(ResolvedLang::En, OnAllCompleteAction::Sleep),
            "Sleep"
        );
        assert_eq!(
            tr_on_all_complete(ResolvedLang::Es, OnAllCompleteAction::Shutdown),
            "Apagar PC"
        );
    }
}
