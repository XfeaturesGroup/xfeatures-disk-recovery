//! Command line: what can be asked, in both languages.

use std::path::PathBuf;

use clap::{ArgAction, Args, CommandFactory, Parser, Subcommand, ValueEnum};
use xfdr_core::category::Category;
use xfdr_core::entry::{Quality, State};
use xfdr_core::filter::{Filter, SortKey};
use xfdr_core::recover::{Arrange, RecoverOptions};
use xfdr_core::scan::{Mode, ScanOptions};

use crate::lang::tr;

#[derive(Parser)]
#[command(name = "xfdr", version, about = tr("Finds deleted files and saves them to another disk", "Находит удалённые файлы и спасает их на другой диск"), disable_help_subcommand = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// A disk, an image or a saved search: begins the talk about it.
    #[arg(value_name = disk())]
    pub source: Option<String>,
    #[arg(long, global = true, value_name = "ru|en", hide_short_help = true, help = tr("Language of the terminal; the window knows ten more: de, es, fr, it, pl, pt, tr, uk, zh, ja", "Язык терминала; окно знает ещё десять: de, es, fr, it, pl, pt, tr, uk, zh, ja"))]
    pub lang: Option<String>,
    #[arg(long, global = true, hide_short_help = true, help = tr("Answer in JSON, for other programs", "Отвечать в JSON, для других программ"))]
    pub json: bool,
    #[arg(long, global = true, hide_short_help = true, help = tr("No colours", "Без цвета"))]
    pub no_color: bool,
    #[arg(short, long, global = true, help = tr("Do not show progress and ask nothing", "Не показывать ход работы и ни о чём не спрашивать"))]
    pub quiet: bool,
    #[arg(short, long, global = true, conflicts_with = "quiet", help = tr("Show the map of the disk, the speed and the log", "Показывать карту диска, скорость и журнал"))]
    pub verbose: bool,
    /// The folder a copy with administrator rights should begin in.
    #[arg(long, global = true, hide = true, value_name = "DIR")]
    pub cwd: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(visible_alias = "list", about = tr("Show disks", "Показать диски"))]
    Disks {
        #[arg(short, long, help = tr("Shadow copies, empty and service devices too", "Также теневые копии, пустые и служебные устройства"))]
        all: bool,
    },
    #[command(about = tr("Everything about a disk or an image: health, partitions, file systems", "Всё о диске или образе: здоровье, разделы, файловые системы"))]
    Info {
        #[arg(value_name = disk(), help = source_help())]
        source: String,
    },
    #[command(about = tr("Find deleted files", "Найти удалённые файлы"), after_help = scan_help())]
    Scan {
        #[arg(value_name = disk(), help = source_help())]
        source: Option<String>,
        #[command(flatten)]
        scan: ScanArgs,
        #[command(flatten)]
        filter: FilterArgs,
        #[arg(short, long, value_name = file("xfdr"), help = tr("Keep the search in a file, to open it later without a new search", "Сохранить поиск в файл, чтобы открыть потом без нового поиска"))]
        save: Option<PathBuf>,
        #[arg(short, long, value_name = "N", help = tr("Only print a list of so many files, 0 for all", "Только вывести список из стольких файлов, 0 — все"))]
        limit: Option<usize>,
    },
    #[command(visible_alias = "ls", about = tr("List the files of a saved search", "Список файлов сохранённого поиска"))]
    Show {
        #[arg(value_name = file("xfdr"), help = tr("A saved search", "Сохранённый поиск"))]
        session: String,
        #[command(flatten)]
        filter: FilterArgs,
        #[arg(short, long, value_name = "N", default_value_t = 100, help = tr("How many files to print, 0 for all", "Сколько файлов вывести, 0 — все"))]
        limit: usize,
        #[arg(long, help = tr("As a tree of folders", "Деревом папок"))]
        tree: bool,
    },
    #[command(about = tr("Find files and save them to another disk at once", "Найти файлы и сразу спасти их на другой диск"))]
    Recover {
        #[arg(value_name = disk(), help = tr("A disk, an image or a saved search (.xfdr)", "Диск, образ или сохранённый поиск (.xfdr)"))]
        source: Option<String>,
        #[arg(short, long, value_name = tr("DIR", "ПАПКА"), help = tr("Where to: a folder on ANOTHER disk", "Куда: папка на ДРУГОМ диске"))]
        output: Option<PathBuf>,
        #[command(flatten)]
        scan: ScanArgs,
        #[command(flatten)]
        filter: FilterArgs,
        #[command(flatten)]
        how: RecoverArgs,
        #[arg(short, long, help = tr("Do not ask before writing", "Не спрашивать перед записью"))]
        yes: bool,
        #[arg(long, value_name = disk(), hide_short_help = true, help = tr("The disk of a saved search is called differently now", "Диск из сохранённого поиска теперь называется иначе"))]
        device: Option<String>,
    },
    #[command(about = tr("Make an image: a copy of a whole disk in a file. The first thing to do with a failing disk", "Снять образ: копию всего диска в файл. С этого начинают, если диск умирает"))]
    Image {
        #[arg(value_name = disk(), help = source_help())]
        source: String,
        #[arg(value_name = file("img"), help = tr("The file to create, on another disk", "Какой файл создать, на другом диске"))]
        file: Option<PathBuf>,
        #[arg(short, long, help = tr("Go on with an image that is not finished", "Продолжить незаконченный образ"))]
        resume: bool,
        #[arg(long, value_name = "N", default_value_t = 1, hide_short_help = true, help = tr("How many more times to try bad sectors", "Сколько ещё раз пробовать плохие секторы"))]
        retries: u32,
        #[arg(long, help = tr("Leave bad areas alone: the least strain for the disk", "Не трогать плохие места: так диску легче всего"))]
        quick: bool,
        #[arg(long, hide_short_help = true, help = force_help())]
        i_know_this_overwrites_deleted_files: bool,
    },
    #[command(about = tr("Show the bytes of a disk or an image", "Показать байты диска или образа"))]
    Hex {
        #[arg(value_name = disk(), help = source_help())]
        source: String,
        #[arg(short, long, value_name = "N", default_value = "0", value_parser = parse_number, help = tr("From where: 4096, 0x1000, 1M, 63s (sectors)", "Откуда: 4096, 0x1000, 1M, 63s (секторы)"))]
        offset: u64,
        #[arg(short, long, value_name = "N", default_value = "512", value_parser = parse_number, help = tr("How much", "Сколько"))]
        length: u64,
    },
    #[command(about = tr("Turn a saved search into a CSV, JSON or HTML report", "Сделать из сохранённого поиска отчёт CSV, JSON или HTML"))]
    Export {
        #[arg(value_name = file("xfdr"), help = tr("A saved search", "Сохранённый поиск"))]
        session: String,
        #[arg(short, long, value_name = tr("FILE", "ФАЙЛ"), help = tr("The report; its extension chooses the format", "Файл отчёта; вид отчёта — по расширению"))]
        output: PathBuf,
        #[command(flatten)]
        filter: FilterArgs,
    },
    #[command(about = tr("Compare recovered files with their checksums", "Сверить спасённые файлы с контрольными суммами"))]
    Verify {
        #[arg(value_name = tr("DIR", "ПАПКА"), help = tr("A folder made by a recovery", "Папка, куда спасали файлы"))]
        dir: PathBuf,
    },
    #[command(visible_alias = "web", about = tr("The same in a window of its own", "То же самое в своём окне"))]
    Ui(UiArgs),
    #[command(about = tr("Full screen in the terminal", "Полноэкранный режим в терминале"))]
    Tui {
        #[arg(value_name = disk(), help = source_help())]
        source: Option<String>,
    },
    #[command(about = tr("Check that everything needed is in place", "Проверить, всё ли нужное на месте"))]
    Doctor,
    #[command(about = tr("Types of files that are recognized by their content", "Какие файлы узнаются по содержимому"))]
    Formats,
    #[command(about = tr("Completion of commands for a shell", "Автодополнение команд для оболочки"))]
    Completions {
        #[arg(value_name = tr("SHELL", "ОБОЛОЧКА"))]
        shell: clap_complete::Shell,
    },
}

fn disk() -> &'static str {
    tr("DISK", "ДИСК")
}

fn file(ext: &str) -> &'static str {
    match ext {
        "img" => tr("FILE.img", "ФАЙЛ.img"),
        _ => tr("FILE.xfdr", "ФАЙЛ.xfdr"),
    }
}

/// Examples in the names of the system it runs on.
pub struct Example {
    pub disk: &'static str,
    pub to: &'static str,
    pub image: &'static str,
}

pub fn example() -> Example {
    if cfg!(windows) {
        Example { disk: "D:", to: tr(r"E:\rescued", r"E:\файлы"), image: tr(r"E:\disk.img", r"E:\диск.img") }
    } else {
        Example { disk: "/dev/sdb1", to: tr("/mnt/usb/rescued", "/mnt/usb/файлы"), image: tr("/mnt/usb/disk.img", "/mnt/usb/диск.img") }
    }
}

/// The first page: what most people need is at the top, the rest is named.
fn overview() -> String {
    let x = example();
    let line = |c: &str, about: &str| format!("  {} {about}\n", crate::term::pad(c, 38, false));
    let v = env!("CARGO_PKG_VERSION");
    if crate::lang::is_ru() {
        [
            format!("Xfeatures Disk Recovery {v}\nНаходит удалённые файлы и спасает их на другой диск. Диск, на котором ищет, только читает.\n\n"),
            line("xfdr", "по шагам: выбрать диск, отметить файлы, спасти"),
            line(&format!("xfdr {}", x.disk), "сразу искать на этом диске"),
            line("xfdr ui", "то же самое в своём окне"),
            "\nКоманды\n".into(),
            line("disks", "показать диски"),
            line(&format!("scan {}", x.disk), "найти удалённые файлы"),
            line(&format!("recover {} -o {}", x.disk, x.to), "найти и сразу спасти всё, что уцелело"),
            line(&format!("image {} {}", x.disk, x.image), "снять образ с диска, который умирает"),
            "\nДля знатоков\n".into(),
            line("info, hex", "здоровье, разделы и байты диска"),
            line("show, export", "сохранённый поиск: список и отчёт CSV, JSON, HTML"),
            line("verify", "сверить спасённое с контрольными суммами"),
            line("tui, formats, doctor, completions", "полный экран, форматы, проверка, автодополнение"),
            line("--json, --lang, --no-color, -q, -v", "для других программ, язык (ru, en), без цвета, тише, подробнее"),
            "\nВсё о команде: xfdr scan --help\n".into(),
            "Коды выхода: 0 готово, 1 ошибка, 2 непонятная команда, 3 нет прав, 4 сюда писать нельзя, 130 прервано\n".into(),
        ]
        .concat()
    } else {
        [
            format!("Xfeatures Disk Recovery {v}\nFinds deleted files and saves them to another disk. The disk it searches is only read.\n\n"),
            line("xfdr", "step by step: choose a disk, mark files, recover them"),
            line(&format!("xfdr {}", x.disk), "search this disk at once"),
            line("xfdr ui", "the same in a window of its own"),
            "\nCommands\n".into(),
            line("disks", "show disks"),
            line(&format!("scan {}", x.disk), "find deleted files"),
            line(&format!("recover {} -o {}", x.disk, x.to), "find and save everything that has survived"),
            line(&format!("image {} {}", x.disk, x.image), "make an image of a failing disk"),
            "\nFor the curious\n".into(),
            line("info, hex", "health, partitions and bytes of a disk"),
            line("show, export", "a saved search: its list, a CSV, JSON or HTML report"),
            line("verify", "compare recovered files with their checksums"),
            line("tui, formats, doctor, completions", "full screen, formats, self-check, completion"),
            line("--json, --lang, --no-color, -q, -v", "for other programs, language (ru, en), plain, quieter, more"),
            "\nAll about a command: xfdr scan --help\n".into(),
            "Exit codes: 0 done, 1 error, 2 unclear command, 3 no rights, 4 unsafe place to write, 130 interrupted\n".into(),
        ]
        .concat()
    }
}

fn scan_help() -> String {
    let x = example();
    crate::trf!(
        "In a terminal the search ends with a talk: what to recover and where to. With -q, --limit or --json, or into a file, it only prints the list.\n\n  xfdr scan {d}                    records about files, takes a minute\n  xfdr scan {d} --deep             all the free space as well\n  xfdr scan {d} --save {s}   and keep the search",
        "В терминале поиск заканчивается разговором: что спасти и куда. С -q, --limit или --json или в файл он только выводит список.\n\n  xfdr scan {d}                    записи о файлах, занимает минуту\n  xfdr scan {d} --deep             и всё свободное место\n  xfdr scan {d} --save {s}   и сохранить поиск",
        d = x.disk,
        s = if cfg!(windows) { r"E:\d.xfdr" } else { "d.xfdr" }
    )
}

/// The command line in the language of the program, what clap says by itself
/// included.
pub fn command() -> clap::Command {
    dress(Cli::command()).mut_subcommands(dress).override_help(overview())
}

fn dress(c: clap::Command) -> clap::Command {
    let places: String = c
        .get_positionals()
        .map(|a| {
            let name = a.get_value_names().and_then(|n| n.first()).map(|n| n.to_string()).unwrap_or_default();
            if a.is_required_set() { format!(" <{name}>") } else { format!(" [{name}]") }
        })
        .collect();
    let name = if c.get_name() == "xfdr" { String::new() } else { format!(" {}", c.get_name()) };
    let usage = format!("xfdr{name}{places} {}", tr("[options]", "[параметры]"));
    let options = tr("Options", "Параметры");
    let help = clap::Arg::new("help")
        .short('h')
        .long("help")
        .action(ArgAction::Help)
        .help_heading(options)
        .help(tr("Short help; --help tells everything", "Краткая справка; --help покажет всё"));
    c.disable_help_flag(true)
        .arg(help)
        .mut_args(|a| {
            // Those written after a group of others would fall into it.
            let own = a.get_help_heading().is_none() || matches!(a.get_id().as_str(), "save" | "limit" | "tree" | "yes" | "device");
            match (a.is_positional(), own) {
                (true, _) => a.help_heading(tr("What to name", "Что указать")),
                (_, true) => a.help_heading(tr("Options", "Параметры")),
                _ => a,
            }
        })
        .override_usage(usage)
        .help_template(tr("{about}\n\n  {usage}\n\n{all-args}{after-help}", "{about}\n\n  {usage}\n\n{all-args}{after-help}"))
}

/// What is wrong with the command line, in the language of the program.
pub fn complaint(e: &clap::Error) -> String {
    use clap::error::{ContextKind as K, ContextValue as V, ErrorKind as E};
    let get = |k| match e.get(k) {
        Some(V::String(s)) => s.clone(),
        Some(V::Strings(v)) => v.join(", "),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let (arg, value) = (get(K::InvalidArg), get(K::InvalidValue));
    let text = match e.kind() {
        E::UnknownArgument => {
            let near = get(K::SuggestedArg);
            let text = crate::trf!("It is not clear what {} means.", "Непонятно, что такое {}.", arg);
            if near.is_empty() { text } else { crate::trf!("{} Maybe {}?", "{} Может быть, {}?", text, near) }
        }
        E::MissingRequiredArgument => crate::trf!("Something is missing: {}", "Не хватает: {}", arg),
        E::InvalidValue if value.is_empty() => crate::trf!("{} needs a value.", "Для {} нужно значение.", arg),
        E::InvalidValue => {
            let of = get(K::ValidValue);
            let text = crate::trf!("“{}” does not suit {}.", "«{}» не подходит для {}.", value, arg);
            if of.is_empty() { text } else { crate::trf!("{} It can be: {}", "{} Можно: {}", text, of) }
        }
        E::ValueValidation => {
            let why = std::error::Error::source(e).map(|s| s.to_string()).unwrap_or_default();
            crate::trf!("“{}” does not suit {}: {}", "«{}» не подходит для {}: {}", value, arg, why)
        }
        E::ArgumentConflict => crate::trf!("{} does not go together with {}.", "{} нельзя вместе с {}.", arg, get(K::PriorArg)),
        _ => return e.to_string(),
    };
    crate::trf!("{}\nHelp: xfdr --help", "{}\nСправка: xfdr --help", text)
}

#[derive(Args, Clone, Debug, Default)]
pub struct UiArgs {
    #[arg(long, value_name = "N", default_value_t = 7878, help = tr("Port; the next free one if taken", "Порт; если занят, следующий свободный"))]
    pub port: u16,
    #[arg(long, help = tr("In the browser, not in a window of its own", "В браузере, а не в своём окне"))]
    pub browser: bool,
    #[arg(long, help = tr("Open nothing, only print the link", "Ничего не открывать, только показать ссылку"))]
    pub no_open: bool,
    #[arg(long, help = tr("Do not ask for administrator rights", "Не запрашивать права администратора"))]
    pub no_elevate: bool,
    /// From a copy of this program without administrator rights.
    #[arg(long, hide = true)]
    pub errand: Option<crate::web::rights::Errand>,
    /// The process whose window shows the page: this one ends with it.
    #[arg(long, hide = true, value_name = "PID")]
    pub window: Option<u32>,
}

fn source_help() -> &'static str {
    if cfg!(windows) {
        tr("A volume (D:), a disk (disk1) or an image file", "Том (D:), диск (disk1) или файл образа")
    } else {
        tr("A volume (/dev/sda1, /home), a disk (/dev/sda) or an image file", "Том (/dev/sda1, /home), диск (/dev/sda) или файл образа")
    }
}

fn force_help() -> &'static str {
    tr("Write even to the disk being recovered. This destroys deleted files", "Писать даже на восстанавливаемый диск. Это уничтожает удалённые файлы")
}

#[derive(Args, Clone, Debug)]
#[command(next_help_heading = tr("Search", "Поиск"))]
pub struct ScanArgs {
    #[arg(short, long, help = tr("Read all the free space too: lost partitions, what was before formatting, files without names", "Прочитать и всё свободное место: пропавшие разделы, то, что было до форматирования, файлы без имён"))]
    pub deep: bool,
    #[arg(long, conflicts_with = "deep", hide_short_help = true, help = tr("Search by content only, for a ruined file system", "Искать только по содержимому: когда файловая система разрушена"))]
    pub carve: bool,
    #[arg(long, value_name = "jpg,zip", value_delimiter = ',', hide_short_help = true, help = tr("What to look for by content: images, jpg, zip… See xfdr formats", "Что искать по содержимому: images, jpg, zip… Список: xfdr formats"))]
    pub types: Vec<String>,
    #[arg(long, hide_short_help = true, help = tr("Show files that are not deleted too, for a disk that does not open", "Показать и неудалённые файлы: для диска, который не открывается"))]
    pub existing: bool,
    #[arg(long, hide_short_help = true, help = tr("Show names known only from the NTFS journal", "Показать имена, известные только из журнала NTFS"))]
    pub traces: bool,
    #[arg(long, hide_short_help = true, help = tr("Search by content inside live files too", "Искать по содержимому и внутри живых файлов"))]
    pub used_space: bool,
}

impl ScanArgs {
    pub fn options(&self) -> ScanOptions {
        ScanOptions {
            mode: if self.carve {
                Mode::Carve
            } else if self.deep {
                Mode::Deep
            } else {
                Mode::Quick
            },
            existing: self.existing,
            traces: self.traces,
            types: self.types.clone(),
            used_space: self.used_space,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum QualityArg {
    Excellent,
    Good,
    Fair,
    Poor,
    Lost,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum StateArg {
    Deleted,
    Recycled,
    Lost,
    Carved,
    Existing,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SortArg {
    Path,
    Name,
    Size,
    Modified,
    Deleted,
    Quality,
    Type,
    Offset,
}

#[derive(Args, Clone, Debug)]
#[command(next_help_heading = tr("Which files", "Какие файлы"))]
pub struct FilterArgs {
    #[arg(short, long, value_name = tr("TEXT", "ТЕКСТ"), help = tr("A part of the path, or a pattern: \"IMG_*.jpg\"", "Часть пути или шаблон: \"IMG_*.jpg\""))]
    pub name: Vec<String>,
    #[arg(short = 't', long = "type", value_name = "image,video", value_delimiter = ',', value_parser = parse_category, help = tr("Kinds: image, video, audio, document, archive, code, database, mail…", "Виды: image, video, audio, document, archive, code, database, mail…"))]
    pub category: Vec<Category>,
    #[arg(short, long, value_name = "jpg,docx", value_delimiter = ',', help = tr("Extensions", "Расширения"))]
    pub ext: Vec<String>,
    #[arg(long, value_name = tr("DIR", "ПАПКА"), help = tr("Only from this folder", "Только из этой папки"))]
    pub dir: Option<String>,
    #[arg(long, help = tr("Service files too: caches, thumbnails, temporary files of programs", "И служебные файлы: кэш, эскизы, временные файлы программ"))]
    pub service: bool,
    #[arg(long, value_name = "GRADE", default_value = "poor", hide_possible_values = true, hide_short_help = true, help = tr("Not worse than: excellent, good, fair, poor, lost", "Не хуже: excellent, good, fair, poor, lost"))]
    pub quality: QualityArg,
    #[arg(long, value_name = "LIST", value_delimiter = ',', hide_possible_values = true, hide_short_help = true, help = tr("How they were found: deleted, recycled, lost, carved, existing", "Как найдены: deleted, recycled, lost, carved, existing"))]
    pub state: Vec<StateArg>,
    #[arg(long, value_name = "SIZE", value_parser = parse_number, hide_short_help = true, help = tr("Not smaller than: 100K, 5M", "Не меньше: 100K, 5M"))]
    pub min_size: Option<u64>,
    #[arg(long, value_name = "SIZE", value_parser = parse_number, hide_short_help = true, help = tr("Not larger than", "Не больше"))]
    pub max_size: Option<u64>,
    #[arg(long, value_name = "DATE", value_parser = parse_date, hide_short_help = true, help = tr("Deleted or changed after: 2026-12-01, 7d, 12h", "Удалены или изменены после: 2026-12-01, 7d, 12h"))]
    pub after: Option<i64>,
    #[arg(long, value_name = "DATE", value_parser = parse_date, hide_short_help = true, help = tr("… or before", "… или до"))]
    pub before: Option<i64>,
    #[arg(long, value_name = "KEY", default_value = "path", hide_possible_values = true, hide_short_help = true, help = tr("Order: path, name, size, modified, deleted, quality, type, offset", "Порядок: path, name, size, modified, deleted, quality, type, offset"))]
    pub sort: SortArg,
    #[arg(long, action = ArgAction::SetTrue, hide_short_help = true, help = tr("In reverse order", "В обратном порядке"))]
    pub desc: bool,
}

impl FilterArgs {
    /// Nothing special is asked for.
    pub fn is_plain(&self) -> bool {
        self.filter() == Filter { min_quality: Some(Quality::Poor), service: Some(false), ..Default::default() }
    }

    pub fn filter(&self) -> Filter {
        Filter {
            service: (!self.service).then_some(false),
            text: self.name.join(" "),
            categories: self.category.clone(),
            exts: self.ext.clone(),
            states: self
                .state
                .iter()
                .map(|s| match s {
                    StateArg::Deleted => State::Deleted,
                    StateArg::Recycled => State::Recycled,
                    StateArg::Lost => State::Lost,
                    StateArg::Carved => State::Carved,
                    StateArg::Existing => State::Existing,
                })
                .collect(),
            min_quality: Some(match self.quality {
                QualityArg::Excellent => Quality::Excellent,
                QualityArg::Good => Quality::Good,
                QualityArg::Fair => Quality::Fair,
                QualityArg::Poor => Quality::Poor,
                QualityArg::Lost => Quality::Lost,
            }),
            min_size: self.min_size,
            max_size: self.max_size,
            after: self.after,
            before: self.before,
            dir: self.dir.as_ref().map(|d| d.replace('\\', "/").trim_matches('/').to_string()),
            sort: match self.sort {
                SortArg::Path => SortKey::Path,
                SortArg::Name => SortKey::Name,
                SortArg::Size => SortKey::Size,
                SortArg::Modified => SortKey::Modified,
                SortArg::Deleted => SortKey::Deleted,
                SortArg::Quality => SortKey::Quality,
                SortArg::Type => SortKey::Category,
                SortArg::Offset => SortKey::Offset,
            },
            desc: self.desc,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ArrangeArg {
    Tree,
    Type,
    Flat,
}

#[derive(Args, Clone, Debug)]
#[command(next_help_heading = tr("How to save", "Как сохранять"))]
pub struct RecoverArgs {
    #[arg(long, value_name = "HOW", default_value = "tree", hide_possible_values = true, help = tr("tree: in the former folders; type: by kind; flat: all together", "tree: по прежним папкам; type: по видам; flat: всё вместе"))]
    pub arrange: ArrangeArg,
    #[arg(long, hide_short_help = true, help = tr("Do not read files again after writing to compare them", "Не читать файлы заново после записи, чтобы сверить"))]
    pub no_verify: bool,
    #[arg(long, hide_short_help = true, help = tr("Do not write the report and SHA256SUMS", "Не писать отчёт и SHA256SUMS"))]
    pub no_report: bool,
    #[arg(long, hide_short_help = true, help = force_help())]
    pub i_know_this_overwrites_deleted_files: bool,
}

impl RecoverArgs {
    pub fn options(&self, hopeless: bool) -> RecoverOptions {
        RecoverOptions {
            arrange: match self.arrange {
                ArrangeArg::Tree => Arrange::Tree,
                ArrangeArg::Type => Arrange::Type,
                ArrangeArg::Flat => Arrange::Flat,
            },
            verify: !self.no_verify,
            hopeless,
            report: !self.no_report,
            exact: false,
            lang: crate::lang::lang(),
            force: self.i_know_this_overwrites_deleted_files,
        }
    }
}

fn parse_category(s: &str) -> Result<Category, String> {
    Category::parse(s).ok_or_else(|| format!("{}: {}", tr("known types", "известные типы"), Category::ALL.map(Category::name).join(", ")))
}

/// 4096, 0x1000, 10K, 1.5M, 63s
pub fn parse_number(s: &str) -> Result<u64, String> {
    let bad = || tr("not a number", "это не число").to_string();
    let t = s.trim().replace('_', "");
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(h, 16).map_err(|_| bad());
    }
    let l = t.to_ascii_lowercase();
    let end = l.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(l.len());
    let (n, unit) = l.split_at(end);
    let shift: u64 = match unit.trim().trim_end_matches("ib").trim_end_matches('b') {
        "" => 1,
        "s" => 512,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return Err(bad()),
    };
    if let Ok(v) = n.parse::<u64>() {
        return v.checked_mul(shift).ok_or_else(bad);
    }
    n.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| (v * shift as f64) as u64).ok_or_else(bad)
}

/// 2026-12-01, 2026-12-01T14:30, 7d, 12h, 30m
fn parse_date(s: &str) -> Result<i64, String> {
    use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
    let bad = || tr("use 2026-12-01, 2026-12-01T14:30, or how long ago: 7d, 12h, 30m", "нужно 2026-12-01, 2026-12-01T14:30 или сколько назад: 7d, 12h, 30m").to_string();
    let t = s.trim();
    let (n, unit) = t.split_at(t.len().saturating_sub(t.chars().last().map_or(0, char::len_utf8)));
    if let Ok(n) = n.parse::<i64>()
        && let Some(ms) = match unit {
            "w" => Some(7 * 86_400_000i64),
            "d" => Some(86_400_000),
            "h" => Some(3_600_000),
            "m" => Some(60_000),
            _ => None,
        }
    {
        return n.checked_mul(ms).map(|d| xfdr_core::control::now_ms() - d).ok_or_else(bad);
    }
    let dt = ["%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(t, f).ok())
        .or_else(|| ["%Y-%m-%d", "%d.%m.%Y"].iter().find_map(|f| NaiveDate::parse_from_str(t, f).ok()).and_then(|d| d.and_hms_opt(0, 0, 0)))
        .ok_or_else(bad)?;
    Local.from_local_datetime(&dt).earliest().map(|d| d.timestamp_millis()).ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::FromArgMatches;

    fn parse(args: &str) -> Result<Cli, clap::Error> {
        command().try_get_matches_from(args.split(' ')).and_then(|m| Cli::from_arg_matches(&m))
    }

    #[test]
    fn the_command_line_is_consistent() {
        command().debug_assert();
        assert_eq!(parse("xfdr D:").unwrap().source.as_deref(), Some("D:"));
        assert!(matches!(parse("xfdr --lang ru disks").unwrap().command, Some(Command::Disks { all: false })));
        let Some(Command::Scan { source: Some(s), filter, .. }) = parse("xfdr scan D: -v").unwrap().command else { panic!() };
        assert!(s == "D:" && filter.is_plain());
        let Some(Command::Scan { filter, .. }) = parse("xfdr scan D: --ext jpg").unwrap().command else { panic!() };
        assert!(!filter.is_plain());
    }

    #[test]
    fn complaints_say_what_is_wrong() {
        for (args, part) in [
            ("xfdr scan D: --dep", "Maybe --deep?"),
            ("xfdr info", "missing: <DISK>"),
            ("xfdr scan D: --quality bad", "It can be: excellent, good, fair, poor, lost"),
            ("xfdr scan D: --min-size x", "not a number"),
            ("xfdr scan D: --carve --deep", "does not go together with"),
            ("xfdr scan D: --limit", "--limit"),
        ] {
            let text = complaint(&parse(args).err().unwrap());
            assert!(text.contains(part) && !text.contains("error:"), "{args}: {text}");
        }
    }

    #[test]
    fn numbers() {
        for (s, n) in [("4096", 4096), ("0x1000", 4096), ("4K", 4096), ("1.5m", 1_572_864), ("63s", 32256), ("2GiB", 2 << 30), ("1_000", 1000), ("5MB", 5 << 20)] {
            assert_eq!(parse_number(s), Ok(n), "{s}");
        }
        for s in ["", "x", "-1", "5q", "99999999999T"] {
            assert!(parse_number(s).is_err(), "{s}");
        }
    }

    #[test]
    fn dates() {
        let d = parse_date("2026-12-01").unwrap();
        assert_eq!(parse_date("01.12.2026"), Ok(d));
        assert_eq!(parse_date("2026-12-01T01:00"), Ok(d + 3_600_000));
        assert!((xfdr_core::control::now_ms() - parse_date("7d").unwrap() - 7 * 86_400_000).abs() < 1000);
        assert!(parse_date("вчера").is_err() && parse_date("").is_err());
    }
}
