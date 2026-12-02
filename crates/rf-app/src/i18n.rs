//! Interface language. Strings are looked up by their Chinese source text, so
//! code stays readable and a missing entry falls back to Chinese.
//!
//! Only the interface is translated: review reports, replies and the editor's
//! decision stay in the report language chosen for each debate.

use rf_core::session::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
    Es,
    Fr,
    Ru,
}

impl Lang {
    pub const ALL: [Lang; 5] = [Lang::Zh, Lang::En, Lang::Es, Lang::Fr, Lang::Ru];

    /// The language's name in itself.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::Zh => "中文",
            Lang::En => "English",
            Lang::Es => "Español",
            Lang::Fr => "Français",
            Lang::Ru => "Русский",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::Ru => "ru",
        }
    }

    fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.code() == code.trim())
    }
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn lang() -> Lang {
    Lang::ALL[LANG.load(Ordering::Relaxed) as usize]
}

/// Restore the saved language, or guess from `$LANG` on first start.
pub fn init() {
    let saved = rf_core::config::settings().language.and_then(|c| Lang::from_code(&c));
    let guessed = || {
        let env = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LC_MESSAGES"))
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default();
        Lang::from_code(env.get(..2).unwrap_or(""))
    };
    if let Some(l) = saved.or_else(guessed) {
        set(l, false);
    }
}

pub fn set(l: Lang, persist: bool) {
    let ix = Lang::ALL.iter().position(|x| *x == l).unwrap_or(0);
    LANG.store(ix as u8, Ordering::Relaxed);
    if persist {
        let _ = rf_core::config::update_settings(|s| s.language = Some(l.code().to_string()));
    }
}

/// Translate a fixed string.
pub fn t(zh: &'static str) -> &'static str {
    let l = lang();
    if l == Lang::Zh {
        return zh;
    }
    match table().get(zh) {
        Some(tr) => tr[l as usize - 1],
        None => zh,
    }
}

/// Translate a pattern and fill its `{}` slots in order.
pub fn tf(zh: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::new();
    let mut parts = t(zh).split("{}");
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    for (i, part) in parts.enumerate() {
        if let Some(a) = args.get(i) {
            out.push_str(&a.to_string());
        }
        out.push_str(part);
    }
    out
}

/// Render an engine message (see `rf_core::text`) in the interface language.
pub fn core(s: &str) -> String {
    if lang() == Lang::Zh {
        return rf_core::text::plain(s);
    }
    if !s.contains('\u{2}') {
        // Sessions from before messages were encoded: recognise the template.
        if let Some(t) = translate_legacy(s) {
            return t;
        }
    }
    rf_core::text::render(s, &|tpl| table().get(tpl).map(|tr| tr[lang() as usize - 1].to_string()))
}

/// Match a plain Chinese message against the templates (`{}` = any text) and
/// translate it, including arguments that are themselves known labels.
fn translate_legacy(s: &str) -> Option<String> {
    if let Some(tr) = table().get(s) {
        return Some(tr[lang() as usize - 1].to_string());
    }
    for (tpl, tr) in ENTRIES {
        if !tpl.contains("{}") {
            continue;
        }
        if let Some(args) = match_template(tpl, s) {
            let mut out = String::new();
            let mut parts = tr[lang() as usize - 1].split("{}");
            out.push_str(parts.next().unwrap_or(""));
            for (i, part) in parts.enumerate() {
                let a = args.get(i).map(String::as_str).unwrap_or("");
                match table().get(a) {
                    Some(t) => out.push_str(t[lang() as usize - 1]),
                    None => out.push_str(a),
                }
                out.push_str(part);
            }
            return Some(out);
        }
    }
    None
}

/// Arguments if `s` has the shape of `tpl` (literal parts in order, `{}` slots
/// matching non-empty text); the last slot takes the rest of the string.
fn match_template(tpl: &str, s: &str) -> Option<Vec<String>> {
    let lits: Vec<&str> = tpl.split("{}").collect();
    let mut rest = s.strip_prefix(lits[0])?;
    let mut args = vec![];
    for (i, lit) in lits.iter().enumerate().skip(1) {
        let last = i == lits.len() - 1;
        let (arg, after) = if last {
            if lit.is_empty() {
                (rest, "")
            } else {
                let at = rest.rfind(lit)?;
                if at + lit.len() != rest.len() {
                    return None;
                }
                (&rest[..at], "")
            }
        } else {
            if lit.is_empty() {
                return None; // adjacent slots are ambiguous
            }
            let at = rest.find(lit)?;
            (&rest[..at], &rest[at + lit.len()..])
        };
        if arg.is_empty() {
            return None;
        }
        args.push(arg.to_string());
        rest = after;
    }
    Some(args)
}

pub fn status(s: &SessionStatus) -> String {
    match s {
        SessionStatus::Paused(r) => tf("等待确认（第 {} 轮前）", &[r]),
        other => t(match other {
            SessionStatus::Created => "未开始",
            SessionStatus::Running => "进行中",
            SessionStatus::Finished(_) => "已完成",
            SessionStatus::Failed(_) => "出错",
            _ => "已停止",
        })
        .to_string(),
    }
}

fn table() -> &'static HashMap<&'static str, [&'static str; 4]> {
    static T: OnceLock<HashMap<&'static str, [&'static str; 4]>> = OnceLock::new();
    T.get_or_init(|| ENTRIES.iter().map(|(zh, tr)| (*zh, *tr)).collect())
}

/// (中文, [English, Español, Français, Русский])
const ENTRIES: &[(&str, [&str; 4])] = &[
    // ── window / sidebar ──
    ("Referee Forge · 论文对抗审稿", ["Referee Forge · Adversarial Peer Review", "Referee Forge · Revisión por pares adversarial", "Referee Forge · Relecture contradictoire", "Referee Forge · Состязательное рецензирование"]),
    ("审稿人 ⇄ 作者 对抗式改稿", ["Reviewer ⇄ Author adversarial revision", "Revisor ⇄ Autor: revisión adversarial", "Relecteur ⇄ Auteur : révision contradictoire", "Рецензент ⇄ Автор: состязательная доработка"]),
    ("新建对抗", ["New debate", "Nuevo debate", "Nouveau débat", "Новый раунд споров"]),
    ("历史会话", ["Sessions", "Sesiones", "Sessions", "Сессии"]),
    ("会话目录: {}", ["Sessions folder: {}", "Carpeta de sesiones: {}", "Dossier des sessions : {}", "Папка сессий: {}"]),
    ("从左侧选择一个会话，或新建对抗。", ["Pick a session on the left, or start a new debate.", "Elige una sesión a la izquierda o inicia un nuevo debate.", "Choisissez une session à gauche ou lancez un nouveau débat.", "Выберите сессию слева или начните новую."]),
    ("{} 轮", ["{} rounds", "{} rondas", "{} tours", "Раундов: {}"]),
    ("界面语言", ["Interface language", "Idioma de la interfaz", "Langue de l'interface", "Язык интерфейса"]),
    // ── statuses / labels from rf-core ──
    ("未开始", ["Not started", "Sin iniciar", "Non démarrée", "Не начата"]),
    ("进行中", ["Running", "En curso", "En cours", "Выполняется"]),
    ("等待确认（第 {} 轮前）", ["Waiting for you (before round {})", "Esperando tu confirmación (antes de la ronda {})", "En attente (avant le tour {})", "Ждёт подтверждения (перед раундом {})"]),
    ("已完成", ["Finished", "Terminada", "Terminée", "Завершена"]),
    ("出错", ["Failed", "Error", "Erreur", "Ошибка"]),
    ("已停止", ["Stopped", "Detenida", "Arrêtée", "Остановлена"]),
    ("接收", ["Accept", "Aceptar", "Accepter", "Принять"]),
    ("小修", ["Minor revision", "Revisión menor", "Révision mineure", "Небольшая доработка"]),
    ("大修", ["Major revision", "Revisión mayor", "Révision majeure", "Серьёзная доработка"]),
    ("拒稿", ["Reject", "Rechazar", "Rejeter", "Отклонить"]),
    ("未给出", ["None given", "Sin indicar", "Non précisé", "Не указано"]),
    ("新问题", ["New", "Nuevo", "Nouveau", "Новое"]),
    ("已解决", ["Resolved", "Resuelto", "Résolu", "Решено"]),
    ("部分解决", ["Partly resolved", "Resuelto en parte", "Partiellement résolu", "Частично решено"]),
    ("未解决", ["Unresolved", "Sin resolver", "Non résolu", "Не решено"]),
    ("接受反驳", ["Rebuttal accepted", "Réplica aceptada", "Réfutation acceptée", "Возражение принято"]),
    ("其他", ["Other", "Otro", "Autre", "Другое"]),
    ("已修改", ["Revised", "Corregido", "Révisé", "Исправлено"]),
    ("部分修改", ["Partly revised", "Corregido en parte", "Partiellement révisé", "Частично исправлено"]),
    ("反驳", ["Rebutted", "Refutado", "Réfuté", "Возражение"]),
    ("澄清", ["Clarified", "Aclarado", "Clarifié", "Пояснено"]),
    ("审稿人", ["Reviewer", "Revisor", "Relecteur", "Рецензент"]),
    ("作者", ["Author", "Autor", "Auteur", "Автор"]),
    ("编辑", ["Editor", "Editor", "Éditeur", "Редактор"]),
    ("方法可靠性", ["Soundness", "Solidez", "Solidité", "Надёжность"]),
    ("创新性", ["Novelty", "Originalidad", "Originalité", "Новизна"]),
    ("研究意义", ["Significance", "Relevancia", "Portée", "Значимость"]),
    ("清晰度", ["Clarity", "Claridad", "Clarté", "Ясность"]),
    ("数据质量", ["Data quality", "Calidad de datos", "Qualité des données", "Качество данных"]),
    ("期刊契合", ["Venue fit", "Ajuste a la revista", "Adéquation à la revue", "Соответствие журналу"]),
    // ── new-debate form ──
    ("/path/to/paper/main.tex 或 paper.md", ["/path/to/paper/main.tex or paper.md", "/ruta/al/articulo/main.tex o paper.md", "/chemin/vers/article/main.tex ou paper.md", "/путь/к/статье/main.tex или paper.md"]),
    ("（可选）数据目录或文件", ["(optional) data folder or file", "(opcional) carpeta o archivo de datos", "(facultatif) dossier ou fichier de données", "(необязательно) папка или файл с данными"]),
    ("（可选）会话标题，默认取文件名", ["(optional) session title; defaults to the paper title", "(opcional) título de la sesión; por defecto, el del artículo", "(facultatif) titre de la session ; par défaut celui de l'article", "(необязательно) название сессии; по умолчанию — заголовок статьи"]),
    ("如 Nature Communications / NeurIPS / 物理学报", ["e.g. Nature Communications / NeurIPS / Physical Review D", "p. ej. Nature Communications / NeurIPS / Physical Review D", "ex. Nature Communications / NeurIPS / Physical Review D", "напр. Nature Communications / NeurIPS / Physical Review D"]),
    ("如 天体物理 · 宇宙学 / 计算机视觉", ["e.g. astrophysics · cosmology / computer vision", "p. ej. astrofísica · cosmología / visión por computador", "ex. astrophysique · cosmologie / vision par ordinateur", "напр. астрофизика · космология / компьютерное зрение"]),
    ("给审稿人的额外要求，如：重点检查统计方法；按顶刊标准严格审稿", ["Extra instructions for the reviewer, e.g. focus on the statistics; review to top-journal standards", "Instrucciones extra para el revisor, p. ej.: revisa a fondo la estadística; exige nivel de revista de primera", "Consignes pour le relecteur, ex. : vérifier surtout les statistiques ; exigence d'une revue de premier plan", "Доп. указания рецензенту, напр.: особое внимание статистике; строгость ведущего журнала"]),
    ("给作者的额外要求，如：不要删除第 4 节；不可新增需要新数据的实验", ["Extra instructions for the author, e.g. keep Section 4; no experiments that need new data", "Instrucciones extra para el autor, p. ej.: no borres la sección 4; nada de experimentos con datos nuevos", "Consignes pour l'auteur, ex. : garder la section 4 ; pas d'expériences nécessitant de nouvelles données", "Доп. указания автору, напр.: не удалять раздел 4; без экспериментов, требующих новых данных"]),
    ("选择数据目录", ["Choose data folder", "Elegir carpeta de datos", "Choisir le dossier de données", "Выбрать папку с данными"]),
    ("选择初稿", ["Choose manuscript", "Elegir manuscrito", "Choisir le manuscrit", "Выбрать рукопись"]),
    ("请先选择初稿文件", ["Choose a manuscript file first", "Primero elige el archivo del manuscrito", "Choisissez d'abord le fichier du manuscrit", "Сначала выберите файл рукописи"]),
    ("找不到初稿文件: {}", ["Manuscript not found: {}", "No se encuentra el manuscrito: {}", "Manuscrit introuvable : {}", "Рукопись не найдена: {}"]),
    ("找不到数据: {}", ["Data not found: {}", "No se encuentran los datos: {}", "Données introuvables : {}", "Данные не найдены: {}"]),
    ("审稿人：{}", ["Reviewer: {}", "Revisor: {}", "Relecteur : {}", "Рецензент: {}"]),
    ("作者：{}", ["Author: {}", "Autor: {}", "Auteur : {}", "Автор: {}"]),
    ("审稿人（Reviewer）", ["Reviewer", "Revisor", "Relecteur", "Рецензент"]),
    ("作者（Author）", ["Author", "Autor", "Auteur", "Автор"]),
    ("与论文一致", ["Same as paper", "Igual que el artículo", "Comme l'article", "Как в статье"]),
    ("中文", ["Chinese", "Chino", "Chinois", "Китайский"]),
    ("English", ["English", "Inglés", "Anglais", "Английский"]),
    ("{} 分", ["{} min", "{} min", "{} min", "{} мин"]),
    ("审稿人评估质量、创新性并提出修改意见；作者据此修改论文或有理有据地反驳；多轮之后由编辑给出结论。所有工作都在会话目录里的副本上进行，原稿不会被改动。", [
        "The reviewer judges quality and novelty and asks for changes; the author revises the paper or argues back with evidence; after several rounds the editor gives a decision. Everything happens on a copy in the session folder — your original is never touched.",
        "El revisor evalúa la calidad y la originalidad y pide cambios; el autor corrige el artículo o replica con argumentos; tras varias rondas, el editor decide. Todo se hace sobre una copia en la carpeta de la sesión: el original no se modifica.",
        "Le relecteur évalue la qualité et l'originalité et demande des modifications ; l'auteur révise l'article ou répond arguments à l'appui ; après plusieurs tours, l'éditeur tranche. Tout se fait sur une copie dans le dossier de session : l'original n'est jamais modifié.",
        "Рецензент оценивает качество и новизну и требует правок; автор дорабатывает статью или аргументированно возражает; после нескольких раундов редактор выносит решение. Работа идёт с копией в папке сессии — оригинал не изменяется.",
    ]),
    ("论文与数据", ["Paper & data", "Artículo y datos", "Article et données", "Статья и данные"]),
    ("初稿", ["Manuscript", "Manuscrito", "Manuscrit", "Рукопись"]),
    ("选择…", ["Browse…", "Examinar…", "Parcourir…", "Обзор…"]),
    ("支持 .tex（会复制整个论文目录：图片、.bib、子文件）和 .md / .txt。", ["Supports .tex (the whole paper folder is copied: figures, .bib, subfiles) and .md / .txt.", "Admite .tex (se copia toda la carpeta: figuras, .bib, subarchivos) y .md / .txt.", "Prend en charge .tex (tout le dossier est copié : figures, .bib, sous-fichiers) et .md / .txt.", "Поддерживаются .tex (копируется вся папка: рисунки, .bib, подфайлы) и .md / .txt."]),
    ("数据", ["Data", "Datos", "Données", "Данные"]),
    ("标题", ["Title", "Título", "Titre", "Название"]),
    ("目标期刊", ["Target venue", "Revista destino", "Revue visée", "Целевой журнал"]),
    ("研究领域", ["Field", "Área", "Domaine", "Область"]),
    ("对抗设置", ["Debate settings", "Ajustes del debate", "Paramètres du débat", "Настройки"]),
    ("最多修改轮数", ["Max revision rounds", "Rondas máximas", "Tours de révision max.", "Макс. раундов"]),
    ("单步超时", ["Step timeout", "Tiempo límite por paso", "Délai par étape", "Тайм-аут шага"]),
    ("报告语言", ["Report language", "Idioma de los informes", "Langue des rapports", "Язык отчётов"]),
    ("选项", ["Options", "Opciones", "Options", "Параметры"]),
    ("每轮之间暂停，让我审阅并给出指示", ["Pause between rounds so I can review and give instructions", "Pausar entre rondas para revisar y dar instrucciones", "Pause entre les tours pour relire et donner des consignes", "Пауза между раундами, чтобы я мог проверить и дать указания"]),
    ("允许联网搜索（查新、核对参考文献）", ["Allow web search (novelty checks, verifying references)", "Permitir búsqueda web (novedad, verificación de referencias)", "Autoriser la recherche web (nouveauté, vérification des références)", "Разрешить поиск в интернете (новизна, проверка ссылок)"]),
    ("出现僵局时提前结束（同一批重大问题连续两轮未解决，交由编辑裁决）", ["End early on a stalemate (same major issues unresolved two rounds running; the editor decides)", "Terminar antes si hay bloqueo (mismos problemas graves sin resolver dos rondas seguidas; decide el editor)", "Arrêter en cas d'impasse (mêmes problèmes majeurs non résolus deux tours de suite ; l'éditeur tranche)", "Завершать при тупике (одни и те же серьёзные замечания не решены два раунда подряд; решает редактор)"]),
    ("只剩小修问题时，作者再改一轮即结束（节省费用）", ["When only minor issues remain, revise once more and finish (saves cost)", "Si solo quedan problemas menores, una corrección más y terminar (ahorra costes)", "S'il ne reste que des points mineurs, une dernière révision puis fin (économise des coûts)", "Если остались только мелкие замечания — ещё одна правка и конец (экономия)"]),
    ("审稿人提示", ["Reviewer notes", "Notas al revisor", "Consignes relecteur", "Указания рецензенту"]),
    ("作者提示", ["Author notes", "Notas al autor", "Consignes auteur", "Указания автору"]),
    ("开始对抗", ["Start debate", "Iniciar debate", "Lancer le débat", "Начать"]),
    // ── agent panel ──
    ("未安装", ["Not installed", "No instalado", "Non installé", "Не установлен"]),
    ("已安装，但 Referee Forge 暂未适配", ["Installed, but Referee Forge doesn't support it yet", "Instalado, pero Referee Forge aún no lo admite", "Installé, mais pas encore pris en charge par Referee Forge", "Установлен, но Referee Forge его пока не поддерживает"]),
    ("默认（由 agent 决定）", ["Default (agent decides)", "Predeterminado (decide el agente)", "Par défaut (choix de l'agent)", "По умолчанию (решает агент)"]),
    ("{}（当前）", ["{} (current)", "{} (actual)", "{} (actuel)", "{} (текущая)"]),
    ("自定义…", ["Custom…", "Personalizado…", "Personnalisé…", "Своя…"]),
    ("默认", ["Default", "Predeterminado", "Par défaut", "По умолчанию"]),
    ("模型 id", ["Model id", "Id del modelo", "Id du modèle", "Id модели"]),
    ("自定义（OpenAI 兼容 / Anthropic）", ["Custom (OpenAI-compatible / Anthropic)", "Personalizado (compatible con OpenAI / Anthropic)", "Personnalisé (compatible OpenAI / Anthropic)", "Свой (совместимый с OpenAI / Anthropic)"]),
    ("如 DEEPSEEK_API_KEY（本地服务可留空）", ["e.g. DEEPSEEK_API_KEY (leave empty for local servers)", "p. ej. DEEPSEEK_API_KEY (vacío para servidores locales)", "ex. DEEPSEEK_API_KEY (vide pour un serveur local)", "напр. DEEPSEEK_API_KEY (пусто для локального сервера)"]),
    ("（可选）模型列表接口，默认 {Base URL}/models", ["(optional) model-list URL; default {Base URL}/models", "(opcional) URL de la lista de modelos; por defecto {Base URL}/models", "(facultatif) URL de la liste des modèles ; par défaut {Base URL}/models", "(необязательно) URL списка моделей; по умолчанию {Base URL}/models"]),
    ("{} 个模型可选", ["{} models available", "{} modelos disponibles", "{} modèles disponibles", "Доступно моделей: {}"]),
    ("{}；可选「默认」或「自定义」", ["{}; choose “Default” or “Custom”", "{}; elige «Predeterminado» o «Personalizado»", "{} ; choisissez « Par défaut » ou « Personnalisé »", "{}; выберите «По умолчанию» или «Своя»"]),
    ("请先填写 Base URL", ["Fill in the Base URL first", "Primero rellena la Base URL", "Renseignez d'abord la Base URL", "Сначала укажите Base URL"]),
    ("获取到 {} 个模型", ["Fetched {} models", "{} modelos obtenidos", "{} modèles récupérés", "Получено моделей: {}"]),
    ("请选择一个已安装的 agent", ["Choose an installed agent", "Elige un agente instalado", "Choisissez un agent installé", "Выберите установленного агента"]),
    ("API 还没有选择模型：点「获取模型」或选择「自定义…」", ["No API model chosen: click “Fetch models” or pick “Custom…”", "No hay modelo de API: pulsa «Obtener modelos» o elige «Personalizado…»", "Aucun modèle d'API : cliquez sur « Récupérer les modèles » ou choisissez « Personnalisé… »", "Модель API не выбрана: нажмите «Получить модели» или выберите «Своя…»"]),
    ("正在获取模型列表…", ["Fetching models…", "Obteniendo modelos…", "Récupération des modèles…", "Получение списка моделей…"]),
    ("完全自动", ["Fully automatic", "Totalmente automático", "Entièrement automatique", "Полностью автоматически"]),
    ("（未勾选时在 bwrap 沙箱中运行：只能写会话目录）", [" (when off, runs in a bwrap sandbox that can only write the session folder)", " (si está desactivado, se ejecuta en un sandbox bwrap que solo escribe en la carpeta de la sesión)", " (désactivé : exécution dans un bac à sable bwrap limité au dossier de session)", " (если выключено — запуск в песочнице bwrap с записью только в папку сессии)"]),
    ("（跳过该 CLI 的所有权限确认，仅在可信环境中使用）", [" (skips all of the CLI's permission checks; trusted environments only)", " (omite todas las confirmaciones de permisos de la CLI; solo en entornos de confianza)", " (ignore toutes les confirmations d'autorisation de la CLI ; environnement de confiance uniquement)", " (пропускает все запросы разрешений CLI; только в доверенной среде)"]),
    ("选择 agent", ["Choose agent", "Elegir agente", "Choisir un agent", "Выберите агента"]),
    ("模型", ["Model", "Modelo", "Modèle", "Модель"]),
    ("搜索模型", ["Search models", "Buscar modelos", "Rechercher un modèle", "Поиск модели"]),
    ("权限", ["Permissions", "Permisos", "Autorisations", "Разрешения"]),
    ("OpenAI 兼容", ["OpenAI-compatible", "Compatible con OpenAI", "Compatible OpenAI", "Совместимый с OpenAI"]),
    ("服务商", ["Provider", "Proveedor", "Fournisseur", "Провайдер"]),
    ("接口格式", ["API format", "Formato de API", "Format d'API", "Формат API"]),
    ("Key 环境变量", ["Key env variable", "Variable de entorno de la clave", "Variable d'env. de la clé", "Переменная с ключом"]),
    ("模型列表接口", ["Model-list URL", "URL de modelos", "URL des modèles", "URL списка моделей"]),
    ("先点「获取模型」", ["Click “Fetch models” first", "Pulsa «Obtener modelos»", "Cliquez sur « Récupérer les modèles »", "Нажмите «Получить модели»"]),
    ("获取中…", ["Fetching…", "Obteniendo…", "Récupération…", "Получение…"]),
    ("获取模型", ["Fetch models", "Obtener modelos", "Récupérer les modèles", "Получить модели"]),
    // ── session view ──
    ("给审稿人的指示（可选），如：第 3 条已和作者达成一致，不必再追究", ["Instructions for the reviewer (optional), e.g. issue 3 is settled with the author, drop it", "Instrucciones al revisor (opcional), p. ej.: el punto 3 ya está acordado con el autor", "Consignes au relecteur (facultatif), ex. : le point 3 est réglé avec l'auteur", "Указания рецензенту (необязательно), напр.: пункт 3 согласован с автором"]),
    ("给作者的指示（可选），如：R1-2 坚持反驳；补做稳健性检验", ["Instructions for the author (optional), e.g. stand by the rebuttal on R1-2; add a robustness check", "Instrucciones al autor (opcional), p. ej.: mantén la réplica a R1-2; añade una prueba de robustez", "Consignes à l'auteur (facultatif), ex. : maintenir la réfutation sur R1-2 ; ajouter un test de robustesse", "Указания автору (необязательно), напр.: держаться возражения по R1-2; добавить проверку устойчивости"]),
    ("上次运行被中断", ["The last run was interrupted", "La última ejecución se interrumpió", "La dernière exécution a été interrompue", "Предыдущий запуск был прерван"]),
    ("无法启动: {}", ["Could not start: {}", "No se pudo iniciar: {}", "Démarrage impossible : {}", "Не удалось запустить: {}"]),
    ("结束对抗，直接出结论", ["End debate, go to decision", "Terminar y pasar a la decisión", "Terminer et passer à la décision", "Завершить и перейти к решению"]),
    ("立即停止", ["Stop now", "Detener ya", "Arrêter maintenant", "Остановить сейчас"]),
    ("开始", ["Start", "Iniciar", "Démarrer", "Начать"]),
    ("继续运行", ["Resume", "Reanudar", "Reprendre", "Продолжить"]),
    ("打开目录", ["Open folder", "Abrir carpeta", "Ouvrir le dossier", "Открыть папку"]),
    ("最新意见：{}", ["Latest: {}", "Último dictamen: {}", "Dernier avis : {}", "Последнее: {}"]),
    ("审稿人 {} ⇄ 作者 {}", ["Reviewer {} ⇄ Author {}", "Revisor {} ⇄ Autor {}", "Relecteur {} ⇄ Auteur {}", "Рецензент {} ⇄ Автор {}"]),
    ("· 最多 {} 轮", ["· up to {} rounds", "· hasta {} rondas", "· {} tours max.", "· до {} раундов"]),
    ("对抗过程", ["Debate", "Debate", "Débat", "Ход споров"]),
    ("问题追踪 ({})", ["Issues ({})", "Problemas ({})", "Points ({})", "Замечания ({})"]),
    ("修订稿", ["Revisions", "Revisiones", "Révisions", "Правки"]),
    ("编辑结论", ["Decision", "Decisión", "Décision", "Решение"]),
    ("第 {} 轮已完成，等待你的确认后开始第 {} 轮", ["Round {} is done; round {} starts once you confirm", "La ronda {} terminó; la ronda {} empezará cuando confirmes", "Le tour {} est terminé ; le tour {} démarre après votre confirmation", "Раунд {} завершён; раунд {} начнётся после вашего подтверждения"]),
    ("你可以先在「问题追踪」和「修订稿」里看看双方的表现，再给出指示（作为真正作者的意见，agent 会遵循）。", ["Check “Issues” and “Revisions” to see how both sides did, then give instructions (the agents follow them as the real authors' wishes).", "Revisa «Problemas» y «Revisiones» para ver cómo lo hicieron ambos y luego da instrucciones (los agentes las siguen como deseos de los autores reales).", "Consultez « Points » et « Révisions » pour juger les deux camps, puis donnez vos consignes (les agents les suivent comme celles des vrais auteurs).", "Посмотрите «Замечания» и «Правки», чтобы оценить обе стороны, затем дайте указания (агенты выполняют их как волю настоящих авторов)."]),
    ("给审稿人", ["To the reviewer", "Al revisor", "Au relecteur", "Рецензенту"]),
    ("给作者", ["To the author", "Al autor", "À l'auteur", "Автору"]),
    ("停止", ["Stop", "Detener", "Arrêter", "Стоп"]),
    ("不再修改，直接出结论", ["No more revisions, go to decision", "Sin más revisiones, pasar a la decisión", "Plus de révisions, passer à la décision", "Без доработок, сразу к решению"]),
    ("继续下一轮", ["Next round", "Siguiente ronda", "Tour suivant", "Следующий раунд"]),
    ("进行中…", ["Running…", "En curso…", "En cours…", "Выполняется…"]),
    ("完成", ["Done", "Hecho", "Terminé", "Готово"]),
    ("失败", ["Failed", "Error", "Échec", "Ошибка"]),
    ("{}分{}秒", ["{}m {}s", "{} min {} s", "{} min {} s", "{} мин {} с"]),
    ("编辑 · 最终结论", ["Editor · final decision", "Editor · decisión final", "Éditeur · décision finale", "Редактор · итоговое решение"]),
    ("第 {} 轮 · {}", ["Round {} · {}", "Ronda {} · {}", "Tour {} · {}", "Раунд {} · {}"]),
    ("{} 过程（{} 次工具调用）", ["{} activity ({} tool calls)", "{} actividad ({} llamadas a herramientas)", "{} l'activité ({} appels d'outils)", "{} ход работы (вызовов инструментов: {})"]),
    ("收起", ["Hide", "Ocultar", "Masquer", "Скрыть"]),
    ("展开", ["Show", "Mostrar", "Afficher", "Показать"]),
    ("查看审稿报告", ["View review", "Ver informe", "Voir le rapport", "Открыть рецензию"]),
    ("查看回复信", ["View response", "Ver respuesta", "Voir la réponse", "Открыть ответ"]),
    ("收起报告", ["Hide report", "Ocultar informe", "Masquer le rapport", "Скрыть отчёт"]),
    ("原始日志", ["Raw log", "Registro", "Journal brut", "Журнал"]),
    ("… 省略前 {} 条，完整记录见原始日志", ["… {} earlier entries hidden; see the raw log", "… {} entradas anteriores ocultas; ver el registro", "… {} entrées précédentes masquées ; voir le journal brut", "… скрыто ранних записей: {}; полный список в журнале"]),
    ("正在准备工作区…", ["Preparing workspace…", "Preparando el espacio de trabajo…", "Préparation de l'espace de travail…", "Подготовка рабочей папки…"]),
    ("尚未开始。点击右上角「开始」。", ["Not started yet. Click “Start” at the top right.", "Aún no ha empezado. Pulsa «Iniciar» arriba a la derecha.", "Pas encore démarré. Cliquez sur « Démarrer » en haut à droite.", "Ещё не начато. Нажмите «Начать» справа вверху."]),
    ("还没有审稿意见。", ["No reviews yet.", "Aún no hay revisiones.", "Pas encore de rapport.", "Рецензий пока нет."]),
    ("编号", ["ID", "Id", "N°", "№"]),
    ("级别", ["Severity", "Gravedad", "Gravité", "Важность"]),
    ("类别", ["Category", "Categoría", "Catégorie", "Категория"]),
    ("问题", ["Issue", "Problema", "Point", "Замечание"]),
    ("第 {} 轮", ["Round {}", "Ronda {}", "Tour {}", "Раунд {}"]),
    ("作者: {}", ["Author: {}", "Autor: {}", "Auteur : {}", "Автор: {}"]),
    ("位置：{}", ["Location: {}", "Ubicación: {}", "Emplacement : {}", "Место: {}"]),
    ("建议：{}", ["Suggestion: {}", "Sugerencia: {}", "Suggestion : {}", "Предложение: {}"]),
    ("第 {} 轮审稿人评估（{}）：{}", ["Round {} reviewer ({}): {}", "Revisor, ronda {} ({}): {}", "Relecteur, tour {} ({}) : {}", "Рецензент, раунд {} ({}): {}"]),
    ("第 {} 轮作者（{}）：{}", ["Round {} author ({}): {}", "Autor, ronda {} ({}): {}", "Auteur, tour {} ({}) : {}", "Автор, раунд {} ({}): {}"]),
    ("改动：{}", ["Changes: {}", "Cambios: {}", "Modifications : {}", "Изменения: {}"]),
    ("作者还没有提交修订。", ["The author hasn't submitted a revision yet.", "El autor aún no ha enviado una revisión.", "L'auteur n'a pas encore soumis de révision.", "Автор ещё не прислал правки."]),
    ("第 {} 轮修订 (v{} → v{})", ["Round {} revision (v{} → v{})", "Revisión de la ronda {} (v{} → v{})", "Révision du tour {} (v{} → v{})", "Правка раунда {} (v{} → v{})"]),
    ("打开 v{} 稿件目录", ["Open v{} folder", "Abrir carpeta v{}", "Ouvrir le dossier v{}", "Открыть папку v{}"]),
    ("打开 latexdiff (diff.tex)", ["Open latexdiff (diff.tex)", "Abrir latexdiff (diff.tex)", "Ouvrir latexdiff (diff.tex)", "Открыть latexdiff (diff.tex)"]),
    ("作者的分析脚本", ["Author's analysis scripts", "Scripts de análisis del autor", "Scripts d'analyse de l'auteur", "Скрипты анализа автора"]),
    ("（本轮没有文本改动）", ["(no text changes this round)", "(sin cambios de texto en esta ronda)", "(aucune modification de texte ce tour-ci)", "(в этом раунде текст не менялся)"]),
    ("… 还有 {} 行，完整内容见 rounds/r{}/changes.diff", ["… {} more lines; full diff in rounds/r{}/changes.diff", "… {} líneas más; diff completo en rounds/r{}/changes.diff", "… encore {} lignes ; diff complet dans rounds/r{}/changes.diff", "… ещё строк: {}; полный diff в rounds/r{}/changes.diff"]),
    ("维度", ["Criterion", "Criterio", "Critère", "Критерий"]),
    ("建议", ["Recommendation", "Recomendación", "Recommandation", "Рекомендация"]),
    ("审稿评分变化（1–5）", ["Review scores over rounds (1–5)", "Puntuaciones por ronda (1–5)", "Notes par tour (1–5)", "Оценки по раундам (1–5)"]),
    ("编辑结论 decision.md", ["Editor's decision (decision.md)", "Decisión del editor (decision.md)", "Décision de l'éditeur (decision.md)", "Решение редактора (decision.md)"]),
    ("对抗结束后，编辑会在这里给出最终结论、争议点裁决和需要你本人决定的事项。", ["When the debate ends, the editor's decision, rulings on contested points and items only you can decide appear here.", "Al terminar el debate, aquí aparecerán la decisión del editor, su arbitraje de los puntos en disputa y lo que solo tú puedes decidir.", "À la fin du débat, la décision de l'éditeur, ses arbitrages et les points que vous seul pouvez trancher apparaîtront ici.", "Когда спор завершится, здесь появятся решение редактора, разбор спорных пунктов и вопросы, которые решать только вам."]),
    // ── engine messages (rf-core `text::msg` templates) ──
    ("错误: {}", ["Error: {}", "Error: {}", "Erreur : {}", "Ошибка: {}"]),
    ("第 {} 轮审稿人建议接收", ["Reviewer recommended acceptance in round {}", "El revisor recomendó aceptar en la ronda {}", "Le relecteur a recommandé l'acceptation au tour {}", "Рецензент рекомендовал принять в раунде {}"]),
    ("用户在第 {} 轮结束对抗", ["You ended the debate in round {}", "Terminaste el debate en la ronda {}", "Vous avez terminé le débat au tour {}", "Вы завершили спор в раунде {}"]),
    ("达到最大修改轮数（{}），已做最终复审", ["Reached the round limit ({}); final check done", "Se alcanzó el límite de rondas ({}); revisión final hecha", "Limite de tours atteinte ({}) ; vérification finale faite", "Достигнут лимит раундов ({}); финальная проверка выполнена"]),
    ("第 {} 轮出现僵局：重大问题 {} 连续两轮未解决，交由编辑裁决", ["Stalemate in round {}: major issues {} unresolved two rounds running; the editor decides", "Bloqueo en la ronda {}: los problemas graves {} siguen sin resolver dos rondas seguidas; decide el editor", "Impasse au tour {} : les points majeurs {} restent non résolus deux tours de suite ; l'éditeur tranche", "Тупик в раунде {}: серьёзные замечания {} не решены два раунда подряд; решает редактор"]),
    ("第 {} 轮起仅剩小修问题，作者再修改一轮后结束", ["Only minor issues left from round {}; one more revision, then finish", "Desde la ronda {} solo quedan problemas menores; una revisión más y fin", "Depuis le tour {}, il ne reste que des points mineurs ; une dernière révision puis fin", "С раунда {} остались только мелкие замечания; ещё одна правка и конец"]),
    ("{} · 未解决 major {} / 共 {} 条", ["{} · {} open major / {} open total", "{} · {} graves abiertos / {} abiertos en total", "{} · {} majeurs ouverts / {} ouverts au total", "{} · открыто серьёзных {} / всего {}"]),
    ("修改 {} 条 · 反驳 {} 条 · {}", ["{} revised · {} rebutted · {}", "{} corregidos · {} refutados · {}", "{} révisés · {} réfutés · {}", "исправлено {} · возражений {} · {}"]),
    ("{} 没有写出 {}（最后的回复：{}）", ["{} did not write {} (last reply: {})", "{} no escribió {} (última respuesta: {})", "{} n'a pas écrit {} (dernière réponse : {})", "{} не создал {} (последний ответ: {})"]),
    ("{} 缺失或无法解析，请 {} 补写", ["{} missing or unreadable; asking the {} to write it", "{} falta o no se puede leer; se pide al {} que lo escriba", "{} manquant ou illisible ; on demande au {} de l'écrire", "{} отсутствует или не читается; просим ({}) его записать"]),
    ("补写失败: {}", ["Rewrite failed: {}", "Falló la reescritura: {}", "Échec de la réécriture : {}", "Не удалось дописать: {}"]),
    ("无文本改动", ["no text changes", "sin cambios de texto", "aucune modification de texte", "без изменений текста"]),
    ("{}使用的 `{}` 未安装或不在 PATH 中", ["{}: `{}` is not installed or not on PATH", "{}: `{}` no está instalado o no está en el PATH", "{} : `{}` n'est pas installé ou absent du PATH", "{}: `{}` не установлен или не найден в PATH"]),
    ("{}的 agent 配置", ["{} agent settings", "configuración del agente ({})", "réglages de l'agent ({})", "настройки агента ({})"]),
    ("{}选择了 API，但没有 API 配置", ["{} uses the API but has no API settings", "{} usa la API pero no tiene configuración de API", "{} utilise l'API mais sans réglages d'API", "{}: выбран API, но нет настроек API"]),
    ("{}的 API 没有选择模型", ["{}: no API model chosen", "{}: no se eligió modelo de API", "{} : aucun modèle d'API choisi", "{}: не выбрана модель API"]),
    ("{}的 API key 环境变量 {} 未设置", ["{}: API key variable {} is not set", "{}: la variable de la clave {} no está definida", "{} : la variable de clé {} n'est pas définie", "{}: переменная ключа API {} не задана"]),
    ("模型 {}", ["Model {}", "Modelo {}", "Modèle {}", "Модель {}"]),
    ("完成 · ${}", ["Done · ${}", "Hecho · ${}", "Terminé · ${}", "Готово · ${}"]),
    ("编辑: {}", ["Edit: {}", "Editar: {}", "Modifier : {}", "Правка: {}"]),
    ("搜索: {}", ["Search: {}", "Buscar: {}", "Recherche : {}", "Поиск: {}"]),
    ("被拒绝的操作: {}", ["Denied actions: {}", "Acciones denegadas: {}", "Actions refusées : {}", "Запрещённые действия: {}"]),
    ("agy 会话已启动", ["agy session started", "Sesión de agy iniciada", "Session agy démarrée", "Сессия agy запущена"]),
    ("模型请求失败", ["Model request failed", "Falló la solicitud al modelo", "Échec de la requête au modèle", "Запрос к модели не удался"]),
    ("输出达到 token 上限被截断", ["Output cut off at the token limit", "Salida cortada por el límite de tokens", "Sortie tronquée à la limite de tokens", "Вывод обрезан по лимиту токенов"]),
    ("重试中 · {}", ["Retrying · {}", "Reintentando · {}", "Nouvel essai · {}", "Повтор · {}"]),
    ("重试失败", ["Retry failed", "Falló el reintento", "Échec du nouvel essai", "Повтор не удался"]),
    ("上下文已压缩", ["Context compacted", "Contexto compactado", "Contexte compacté", "Контекст сжат"]),
    ("pi 运行被中止", ["pi run aborted", "Ejecución de pi abortada", "Exécution de pi interrompue", "Запуск pi прерван"]),
    ("启动 API agent · {} · {}", ["Starting API agent · {} · {}", "Iniciando agente API · {} · {}", "Démarrage de l'agent API · {} · {}", "Запуск API-агента · {} · {}"]),
    ("环境变量 {} 未设置（{} 的 API key）", ["Environment variable {} is not set (API key for {})", "La variable de entorno {} no está definida (clave de API de {})", "Variable d'environnement {} non définie (clé d'API de {})", "Переменная окружения {} не задана (ключ API для {})"]),
    ("{} 返回 {}: {}", ["{} returned {}: {}", "{} devolvió {}: {}", "{} a renvoyé {} : {}", "{} вернул {}: {}"]),
    ("无法访问 {}: {}", ["Cannot reach {}: {}", "No se puede acceder a {}: {}", "Impossible de joindre {} : {}", "Нет доступа к {}: {}"]),
    ("{} 的返回中没有找到模型列表", ["No model list found in the response from {}", "No hay lista de modelos en la respuesta de {}", "Aucune liste de modèles dans la réponse de {}", "В ответе {} нет списка моделей"]),
    ("模型拒绝了请求 (refusal) {}", ["The model refused the request {}", "El modelo rechazó la solicitud {}", "Le modèle a refusé la requête {}", "Модель отказалась выполнить запрос {}"]),
    ("已取消", ["cancelled", "cancelado", "annulé", "отменено"]),
    ("启动 {} · {}", ["Starting {} · {}", "Iniciando {} · {}", "Démarrage de {} · {}", "Запуск {} · {}"]),
    ("超时", ["timed out", "superó el tiempo límite", "a expiré", "превысил время"]),
    ("{} 运行{}", ["{} {}", "{}: {}", "{} : {}", "{}: {}"]),
    ("pi 需要 bubblewrap（bwrap）沙箱：请安装 bubblewrap，或在权限中勾选「完全自动」", ["pi needs the bubblewrap (bwrap) sandbox: install bubblewrap, or tick “Fully automatic” under Permissions", "pi necesita el sandbox bubblewrap (bwrap): instala bubblewrap o marca «Totalmente automático» en Permisos", "pi a besoin du bac à sable bubblewrap (bwrap) : installez bubblewrap ou cochez « Entièrement automatique » dans Autorisations", "pi нужна песочница bubblewrap (bwrap): установите bubblewrap или включите «Полностью автоматически» в разделе «Разрешения»"]),
    ("没有 Codex 模型缓存（先运行一次 codex）", ["No Codex model cache (run codex once first)", "No hay caché de modelos de Codex (ejecuta codex una vez)", "Pas de cache de modèles Codex (lancez codex une fois)", "Нет кэша моделей Codex (сначала запустите codex)"]),
    ("在 agent 中保留会话记录（可用 claude --resume / codex resume 查看；agy 总会保存，pi 和 API 从不保存）", ["Keep these runs in the agent's own history (viewable with claude --resume / codex resume; agy always keeps them, pi and the API never do)", "Guardar estas ejecuciones en el historial del agente (claude --resume / codex resume; agy siempre las guarda, pi y la API nunca)", "Conserver ces exécutions dans l'historique de l'agent (claude --resume / codex resume ; agy les garde toujours, pi et l'API jamais)", "Сохранять эти запуски в истории агента (claude --resume / codex resume; agy сохраняет всегда, pi и API — никогда)"]),
    ("语言", ["Language", "Idioma", "Langue", "Язык"]),
    ("打开会话目录", ["Open sessions folder", "Abrir carpeta de sesiones", "Ouvrir le dossier des sessions", "Открыть папку сессий"]),
    ("会话目录", ["Sessions folder", "Carpeta de sesiones", "Dossier des sessions", "Папка сессий"]),
    ("所有对抗会话（论文副本、各轮审稿与修订、日志、编辑结论）都保存在这里", ["Every debate (paper copies, each round's reviews and revisions, logs, the editor's decision) is saved here", "Aquí se guarda cada debate (copias del artículo, revisiones de cada ronda, registros y la decisión del editor)", "Chaque débat (copies de l'article, rapports et révisions de chaque tour, journaux, décision de l'éditeur) est enregistré ici", "Здесь хранятся все споры (копии статьи, рецензии и правки по раундам, журналы, решение редактора)"]),
    ("数据库", ["Database", "Base de datos", "Base de données", "База данных"]),
    ("设置", ["Settings", "Ajustes", "Paramètres", "Настройки"]),
    ("选择数据库位置", ["Choose database location", "Elegir ubicación de la base de datos", "Choisir l'emplacement de la base de données", "Выбрать расположение базы данных"]),
    ("有对抗正在运行，请先停止或等它结束后再更改数据库位置", ["A debate is running; stop it or let it finish before moving the database", "Hay un debate en curso; detenlo o espera a que termine antes de mover la base de datos", "Un débat est en cours ; arrêtez-le ou attendez sa fin avant de déplacer la base de données", "Идёт спор; остановите его или дождитесь окончания, прежде чем переносить базу данных"]),
    ("界面使用的语言。审稿报告等内容的语言在新建对抗时单独设置。", ["The language of the interface. The language of reviews and other reports is set per debate when you create it.", "El idioma de la interfaz. El idioma de los informes se elige en cada debate al crearlo.", "La langue de l'interface. Celle des rapports se choisit pour chaque débat à sa création.", "Язык интерфейса. Язык рецензий и отчётов задаётся для каждого спора при его создании."]),
    ("正在把会话复制到 {} …", ["Copying sessions to {} …", "Copiando sesiones a {} …", "Copie des sessions vers {} …", "Копирование сессий в {} …"]),
    ("已将 {} 个会话复制到 {}，数据库已切换到新位置。", ["Copied {} sessions to {}; the database now lives there.", "Se copiaron {} sesiones a {}; la base de datos está ahora allí.", "{} sessions copiées vers {} ; la base de données y est maintenant.", "Скопировано сессий: {} в {}; база данных теперь там."]),
    ("新位置已有同名会话，以下会话已改名：{}", ["Some names were already taken at the new location, so these sessions were renamed: {}", "Algunos nombres ya existían en la nueva ubicación; se renombraron: {}", "Certains noms existaient déjà au nouvel emplacement ; sessions renommées : {}", "Некоторые имена уже заняты в новом месте; переименованы: {}"]),
    ("是否删除旧目录 {} 中的这些会话？", ["Delete these sessions from the old folder {}?", "¿Borrar estas sesiones de la carpeta antigua {}?", "Supprimer ces sessions de l'ancien dossier {} ?", "Удалить эти сессии из старой папки {}?"]),
    ("删除旧目录", ["Delete old folder", "Borrar carpeta antigua", "Supprimer l'ancien dossier", "Удалить старую папку"]),
    ("保留旧目录", ["Keep old folder", "Conservar carpeta antigua", "Garder l'ancien dossier", "Оставить старую папку"]),
    ("已删除旧目录 {}。", ["Deleted the old folder {}.", "Se borró la carpeta antigua {}.", "Ancien dossier {} supprimé.", "Старая папка {} удалена."]),
    ("已删除旧会话；旧目录 {} 里还有其他文件，已保留。", ["Deleted the old sessions; the old folder {} holds other files, so it was kept.", "Se borraron las sesiones antiguas; la carpeta {} contiene otros archivos y se conservó.", "Anciennes sessions supprimées ; le dossier {} contient d'autres fichiers et a été conservé.", "Старые сессии удалены; в папке {} есть другие файлы, она сохранена."]),
    ("数据库已切换。旧目录 {} 保持不变。", ["Database switched. The old folder {} was left as it is.", "Base de datos cambiada. La carpeta antigua {} no se tocó.", "Base de données changée. L'ancien dossier {} est inchangé.", "База данных переключена. Старая папка {} не изменена."]),
    ("当前位置由环境变量 PAPER_RF_HOME 指定，需去掉该变量才能在这里更改。", ["This location comes from the PAPER_RF_HOME environment variable; unset it to change the location here.", "Esta ubicación viene de la variable PAPER_RF_HOME; quítala para cambiarla aquí.", "Cet emplacement vient de la variable PAPER_RF_HOME ; supprimez-la pour le modifier ici.", "Расположение задано переменной PAPER_RF_HOME; уберите её, чтобы менять здесь."]),
    ("打开", ["Open", "Abrir", "Ouvrir", "Открыть"]),
    ("更改位置…", ["Change location…", "Cambiar ubicación…", "Changer d'emplacement…", "Изменить расположение…"]),
    ("恢复默认位置", ["Reset to default", "Restablecer ubicación", "Emplacement par défaut", "По умолчанию"]),
    ("更改位置时会把现有会话复制到新位置，完成后再询问是否删除旧目录。", ["Changing the location copies existing sessions to the new place, then asks whether to delete the old folder.", "Al cambiar la ubicación se copian las sesiones existentes y luego se pregunta si borrar la carpeta antigua.", "Changer d'emplacement copie les sessions existantes, puis demande s'il faut supprimer l'ancien dossier.", "При смене расположения сессии копируются, затем спрашивается, удалять ли старую папку."]),
    ("新位置不能在旧数据库目录里面", ["The new location can't be inside the old database folder", "La nueva ubicación no puede estar dentro de la carpeta antigua", "Le nouvel emplacement ne peut pas être dans l'ancien dossier", "Новое расположение не может быть внутри старой папки базы данных"]),
    ("输入 {} · 输出 {} tokens", ["in {} · out {} tokens", "entrada {} · salida {} tokens", "entrée {} · sortie {} tokens", "вход {} · выход {} токенов"]),
    ("正在用 latexdiff 生成并编译对比 PDF…", ["Running latexdiff and compiling the comparison PDF…", "Ejecutando latexdiff y compilando el PDF comparativo…", "latexdiff et compilation du PDF comparatif…", "latexdiff и компиляция PDF сравнения…"]),
    ("正在生成对比页面…", ["Building the comparison page…", "Generando la página comparativa…", "Création de la page comparative…", "Создание страницы сравнения…"]),
    ("已生成：{}", ["Created: {}", "Generado: {}", "Créé : {}", "Создано: {}"]),
    ("已写入 {} 个文件到 {}。", ["Wrote {} files to {}.", "Se escribieron {} archivos en {}.", "{} fichiers écrits dans {}.", "Записано файлов: {} в {}."]),
    ("原文件已备份：{}", ["Originals backed up as: {}", "Originales respaldados como: {}", "Originaux sauvegardés : {}", "Оригиналы сохранены как: {}"]),
    ("原稿目录里的文件已经和终稿一致，没有需要写入的内容。", ["The paper folder already matches the final version; nothing to write.", "La carpeta del artículo ya coincide con la versión final; no hay nada que escribir.", "Le dossier de l'article correspond déjà à la version finale ; rien à écrire.", "Папка статьи уже совпадает с итоговой версией; записывать нечего."]),
    ("修改", ["changed", "modificado", "modifié", "изменён"]),
    ("新增", ["new", "nuevo", "nouveau", "новый"]),
    ("（原稿目录中的文件在对抗期间被改动过）", [" (edited in the paper folder during the debate)", " (editado en la carpeta durante el debate)", " (modifié dans le dossier pendant le débat)", " (изменён в папке статьи во время спора)"]),
    ("将把终稿 v{} 的以下文件写入 {}，被替换的原文件会改名为 .bak 备份：", ["These files from final version v{} will be written to {}; each replaced original is renamed to .bak first:", "Estos archivos de la versión final v{} se escribirán en {}; cada original reemplazado se renombra a .bak:", "Ces fichiers de la version finale v{} seront écrits dans {} ; chaque original remplacé est renommé en .bak :", "Эти файлы итоговой версии v{} будут записаны в {}; заменяемые оригиналы переименуются в .bak:"]),
    ("有文件在对抗期间被你改动过：这些改动不会丢失（同样备份为 .bak），但不会合并进终稿。", ["Some files were edited by you during the debate: those edits are kept in the .bak backups but not merged into the final version.", "Editaste algunos archivos durante el debate: esos cambios se conservan en los .bak, pero no se fusionan con la versión final.", "Vous avez modifié des fichiers pendant le débat : ces modifications sont conservées dans les .bak, mais pas fusionnées dans la version finale.", "Некоторые файлы вы меняли во время спора: эти правки сохранятся в .bak, но не войдут в итоговую версию."]),
    ("确认写入", ["Write files", "Escribir archivos", "Écrire les fichiers", "Записать файлы"]),
    ("取消", ["Cancel", "Cancelar", "Annuler", "Отмена"]),
    ("终稿 v{}", ["Final version v{}", "Versión final v{}", "Version finale v{}", "Итоговая версия v{}"]),
    ("对比原稿和终稿：用 latexdiff 生成标出增删的 PDF。", ["Compare the original with the final version: latexdiff builds a PDF with every deletion and insertion marked.", "Compara el original con la versión final: latexdiff genera un PDF con las eliminaciones e inserciones marcadas.", "Comparer l'original à la version finale : latexdiff produit un PDF où suppressions et ajouts sont marqués.", "Сравнение оригинала с итоговой версией: latexdiff создаёт PDF с отмеченными удалениями и вставками."]),
    ("对比原稿和终稿：生成逐词标出增删的网页（删除为红色删除线，新增为绿色）。", ["Compare the original with the final version: a web page marks every changed word (deletions struck through in red, insertions in green).", "Compara el original con la versión final: una página web marca cada palabra cambiada (eliminaciones tachadas en rojo, inserciones en verde).", "Comparer l'original à la version finale : une page web marque chaque mot modifié (suppressions barrées en rouge, ajouts en vert).", "Сравнение оригинала с итоговой версией: веб-страница отмечает каждое изменённое слово (удаления — красным зачёркиванием, вставки — зелёным)."]),
    ("生成中…", ["Building…", "Generando…", "Création…", "Создание…"]),
    ("生成对比 PDF", ["Build comparison PDF", "Generar PDF comparativo", "Créer le PDF comparatif", "Создать PDF сравнения"]),
    ("生成对比页面", ["Build comparison page", "Generar página comparativa", "Créer la page comparative", "Создать страницу сравнения"]),
    ("打开对比", ["Open comparison", "Abrir comparación", "Ouvrir la comparaison", "Открыть сравнение"]),
    ("打开终稿目录", ["Open final folder", "Abrir carpeta final", "Ouvrir le dossier final", "Открыть папку итоговой версии"]),
    ("应用到原稿目录…", ["Apply to paper folder…", "Aplicar a la carpeta del artículo…", "Appliquer au dossier de l'article…", "Применить к папке статьи…"]),
    ("作者还没有提交修订", ["The author hasn't submitted a revision yet", "El autor aún no ha enviado una revisión", "L'auteur n'a pas encore soumis de révision", "Автор ещё не прислал правки"]),
    ("需要安装 {} 才能生成 LaTeX 对比 PDF", ["{} is needed to build the LaTeX comparison PDF", "Se necesita {} para generar el PDF comparativo de LaTeX", "{} est nécessaire pour créer le PDF comparatif LaTeX", "Для PDF сравнения LaTeX нужен {}"]),
    ("LaTeX 编译超时", ["LaTeX compilation timed out", "La compilación de LaTeX superó el tiempo límite", "La compilation LaTeX a expiré", "Компиляция LaTeX превысила время"]),
    ("对比 PDF 编译失败：{}（日志见 {}）", ["Comparison PDF failed to compile: {} (log: {})", "Falló la compilación del PDF comparativo: {} (registro: {})", "Échec de compilation du PDF comparatif : {} (journal : {})", "PDF сравнения не скомпилировался: {} (журнал: {})"]),
    ("找不到原稿所在目录 {}", ["Paper folder not found: {}", "No se encuentra la carpeta del artículo: {}", "Dossier de l'article introuvable : {}", "Папка статьи не найдена: {}"]),
    ("数据库：{}", ["Database: {}", "Base de datos: {}", "Base de données : {}", "База данных: {}"]),
    ("刷新会话列表", ["Refresh session list", "Actualizar lista de sesiones", "Actualiser la liste des sessions", "Обновить список сессий"]),
    ("pi 的沙箱只支持 Linux：在这个系统上请在权限中勾选「完全自动」", ["pi's sandbox only exists on Linux: on this system, tick “Fully automatic” under Permissions", "El sandbox de pi solo existe en Linux: en este sistema marca «Totalmente automático» en Permisos", "Le bac à sable de pi n'existe que sous Linux : sur ce système, cochez « Entièrement automatique » dans Autorisations", "Песочница pi есть только в Linux: в этой системе включите «Полностью автоматически» в разделе «Разрешения»"]),
    ("{} 需要 bubblewrap（bwrap）沙箱：请安装 bubblewrap，或在权限中勾选「完全自动」", ["{} needs the bubblewrap (bwrap) sandbox: install bubblewrap, or tick “Fully automatic” under Permissions", "{} necesita el sandbox bubblewrap (bwrap): instala bubblewrap o marca «Totalmente automático» en Permisos", "{} a besoin du bac à sable bubblewrap (bwrap) : installez bubblewrap ou cochez « Entièrement automatique » dans Autorisations", "{} нужна песочница bubblewrap (bwrap): установите bubblewrap или включите «Полностью автоматически» в разделе «Разрешения»"]),
    ("{} 的沙箱只支持 Linux：在这个系统上请在权限中勾选「完全自动」", ["{}'s sandbox only exists on Linux: on this system, tick “Fully automatic” under Permissions", "El sandbox de {} solo existe en Linux: en este sistema marca «Totalmente automático» en Permisos", "Le bac à sable de {} n'existe que sous Linux : sur ce système, cochez « Entièrement automatique » dans Autorisations", "Песочница {} есть только в Linux: в этой системе включите «Полностью автоматически» в разделе «Разрешения»"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every literal passed to `t(...)` / `tf(...)` in the app has a translation.
    #[test]
    fn all_keys_translated() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut missing = vec![];
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() == "i18n.rs" {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for start in ["t(", "tf("] {
                for (i, _) in src.match_indices(start) {
                    // Skip identifiers ending in t/tf, e.g. `set(` or `default(`.
                    let prev = src[..i].chars().next_back().unwrap_or(' ');
                    if prev.is_alphanumeric() || prev == '_' {
                        continue;
                    }
                    // The key may start on the next line.
                    let rest = src[i + start.len()..].trim_start();
                    let Some(rest) = rest.strip_prefix('"') else { continue };
                    let key = &rest[..rest.find('"').unwrap()];
                    if !table().contains_key(key) {
                        missing.push(format!("{}: {key}", path.display()));
                    }
                }
            }
        }
        // Engine message templates in rf-core.
        let core = concat!(env!("CARGO_MANIFEST_DIR"), "/../rf-core/src");
        let mut stack = vec![std::path::PathBuf::from(core)];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.file_name().unwrap() == "text.rs" {
                    continue; // its tests use made-up templates
                }
                let src = std::fs::read_to_string(&path).unwrap();
                for (i, _) in src.match_indices("msg(") {
                    let prev = src[..i].chars().next_back().unwrap_or(' ');
                    if prev.is_alphanumeric() || prev == '_' {
                        continue;
                    }
                    let rest = src[i + 4..].trim_start();
                    let Some(rest) = rest.strip_prefix('"') else { continue };
                    let key = &rest[..rest.find('"').unwrap()];
                    if !table().contains_key(key) {
                        missing.push(format!("{}: {key}", path.display()));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "untranslated:\n{}", missing.join("\n"));
    }

    #[test]
    fn fills_slots() {
        set(Lang::En, false);
        assert_eq!(tf("第 {} 轮 · {}", &[&2, &"x"]), "Round 2 · x");
        assert_eq!(t("新建对抗"), "New debate");
        // Plain (pre-encoding) engine messages are recognised too.
        assert_eq!(core("拒稿 · 未解决 major 5 / 共 10 条"), "Reject · 5 open major / 10 open total");
        assert_eq!(core("达到最大修改轮数（1），已做最终复审"), "Reached the round limit (1); final check done");
        assert_eq!(core("random text"), "random text");
        set(Lang::Zh, false);
        assert_eq!(tf("第 {} 轮 · {}", &[&2, &"x"]), "第 2 轮 · x");
    }
}

/// Input placeholders are set once on their state entity, so views keep track
/// of them and re-apply translations after the language changes.
#[derive(Default)]
pub struct Placeholders {
    inputs: Vec<(gpui_kit::Entity<InputState>, &'static str)>,
    areas: Vec<(gpui_kit::Entity<TextareaState>, &'static str)>,
    lang: Option<Lang>,
}

use gpui_kit::component::input::{InputState, TextareaState};

impl Placeholders {
    pub fn input(&mut self, e: &gpui_kit::Entity<InputState>, zh: &'static str) {
        self.inputs.push((e.clone(), zh));
    }

    pub fn area(&mut self, e: &gpui_kit::Entity<TextareaState>, zh: &'static str) {
        self.areas.push((e.clone(), zh));
    }

    /// Call from `render`; does nothing unless the language changed.
    pub fn refresh(&mut self, window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        if self.lang == Some(lang()) {
            return;
        }
        self.lang = Some(lang());
        for (e, zh) in &self.inputs {
            e.update(cx, |s, cx| s.set_placeholder(t(zh), window, cx));
        }
        for (e, zh) in &self.areas {
            e.update(cx, |s, cx| s.set_placeholder(t(zh), window, cx));
        }
    }
}
