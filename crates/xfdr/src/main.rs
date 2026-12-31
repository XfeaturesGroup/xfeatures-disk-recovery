//! `xfdr`: the command line, the terminal interface and the web interface of
//! Xfeatures Disk Recovery.

// First: its macros take the place of the standard ones in all the others.
#[macro_use]
mod say;

mod cli;
mod cmd;
mod console;
mod guide;
mod lang;
mod places;
mod progress;
mod sources;
mod term;
mod tui;
mod web;
mod words;

use clap::FromArgMatches;
use xfdr_core::error::{Error, Result};
use xfdr_core::imaging::ImageOptions;
use xfdr_core::text;

use cli::{Cli, Command};
use guide::Order;
use lang::tr;
use progress::Look;

/// Libraries come from the folder of the system only. By itself Windows looks
/// for them beside the program first, and that may be Downloads, where anything
/// may lie: it would get the rights of an administrator together with us.
#[cfg(windows)]
fn trust_only_the_system() {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
    // SAFETY: takes a flag. Those linked in already are guarded by `build.rs`.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}

fn main() {
    #[cfg(windows)]
    trust_only_the_system();
    let args: Vec<String> = std::env::args().skip(1).collect();
    lang::init(&args);
    // The page has a window of its own, everything else speaks here.
    if args.first().is_some_and(|a| a != "ui") {
        console::need();
    }
    let cli = match cli::command().try_get_matches().and_then(|m| Cli::from_arg_matches(&m)) {
        Ok(c) => c,
        Err(e) if e.use_stderr() => {
            eprintln!("\n{}\n", term::wrapped(&cli::complaint(&e), 2));
            std::process::exit(2);
        }
        // The help and the version.
        Err(e) => e.exit(),
    };
    term::init(cli.no_color || cli.json);
    progress::catch_interrupt();
    leave_some_cores();
    if let Some(d) = &cli.cwd {
        let _ = std::env::set_current_dir(d);
    }
    let code = match run(&cli) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            console::need();
            if cli.json {
                println!("{}", cmd::failure(&e));
            } else {
                let text = term::wrapped(&cmd::explain(&e), 2);
                eprintln!("\n{}\n", text.lines().map(|l| term::rgb(term::BAD, l)).collect::<Vec<_>>().join("\n"));
            }
            // A scheduled task has a window of its own too, and nobody to press a key.
            if matches!(cli.command, None | Some(Command::Ui(_))) && console::is_own() {
                println!("  {}", term::dim(tr("Press Enter to close this window", "Нажмите Enter, чтобы закрыть окно")));
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            cmd::exit_code(&e)
        }
    };
    if let Some(e) = say::fault() {
        eprintln!("\n  {}\n", trf!("The output could not be written: {}", "Не удалось записать вывод: {}", e));
        std::process::exit(code.max(1));
    }
    std::process::exit(code);
}

/// A search takes all it is given; the rest of the system must stay usable.
fn leave_some_cores() {
    if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    // Fails only when the pool exists already, which changes nothing.
    let _ = xfdr_core::rayon::ThreadPoolBuilder::new().num_threads(n - n.div_ceil(8).min(n - 1)).build_global();
}

fn run(cli: &Cli) -> Result<bool> {
    let json = cli.json;
    let look = match cli {
        _ if cli.quiet || json => Look::Quiet,
        _ if cli.verbose => Look::Full,
        _ => Look::Plain,
    };
    // Whatever is left out of a command is asked for, if there is anybody to ask.
    let talk = look != Look::Quiet && term::can_talk();
    let which = || Error::Unsupported(text!("Which disk? They are listed by: xfdr disks", "На каком диске? Список: xfdr disks"));
    match &cli.command {
        None => match cli.source.as_deref() {
            None if console::from_desktop() => web::run(&cli::UiArgs { port: 7878, ..Default::default() })?,
            None if !talk => print!("{}", cli::command().render_help()),
            source => {
                let r = if talk { guide::run(Order { source, ..Default::default() }, look) } else { cmd::results::list(source.unwrap_or_default(), json, look) };
                r.map_err(|e| match e {
                    // A mistyped command looks like a name of a disk.
                    Error::NotFound(p) if !p.contains(['/', '\\', '.']) => Error::Unsupported(text!(
                        "There is no command, disk or file called {}. Everything there is: xfdr --help",
                        "Нет ни команды, ни диска, ни файла с названием {}. Всё, что есть: xfdr --help",
                        p
                    )),
                    e => e,
                })?
            }
        },
        Some(Command::Disks { all }) => cmd::disks::disks(*all, json)?,
        Some(Command::Info { source }) => cmd::disks::info(source, json)?,
        Some(Command::Scan { source, scan, filter, save, limit }) => {
            if talk && limit.is_none() && filter.is_plain() {
                guide::run(Order { source: source.as_deref(), options: scan.options(), save: save.as_deref(), device: None }, look)?
            } else {
                cmd::results::scan(source.as_deref().ok_or_else(which)?, scan, filter, save.as_deref(), limit.unwrap_or(40), json, look)?
            }
        }
        Some(Command::Show { session, filter, limit, tree }) => cmd::results::show(session, filter, *limit, *tree, json)?,
        Some(Command::Recover { source, output: None, scan, filter, device, .. }) if talk && filter.is_plain() => {
            guide::run(Order { source: source.as_deref(), options: scan.options(), save: None, device: device.as_deref() }, look)?
        }
        Some(Command::Recover { source, output, scan, filter, how, yes, device }) => {
            let to =
                output.as_deref().ok_or_else(|| Error::Unsupported(text!("Where to? Name a folder on another disk: -o DIR", "Куда? Назовите папку на другом диске: -o ПАПКА")))?;
            cmd::results::recover(source.as_deref().ok_or_else(which)?, to, scan, filter, how, *yes, device.as_deref(), json, look)?
        }
        Some(Command::Image { source, file, resume, retries, quick, i_know_this_overwrites_deleted_files }) => match file {
            Some(f) => {
                let opts = ImageOptions { resume: *resume, retries: *retries, quick: *quick, force: *i_know_this_overwrites_deleted_files };
                cmd::tools::image(source, f, opts, json, look)?
            }
            None if talk => guide::image(source, look)?,
            None => return Err(Error::Unsupported(text!("Into which file? Name one on another disk.", "В какой файл? Назовите его на другом диске."))),
        },
        Some(Command::Hex { source, offset, length }) => cmd::tools::hex(source, *offset, *length)?,
        Some(Command::Export { session, output, filter }) => cmd::results::export(session, output, filter)?,
        Some(Command::Verify { dir }) => return cmd::tools::verify(dir),
        Some(Command::Ui(a)) => web::run(a)?,
        Some(Command::Tui { source }) => tui::run(source.as_deref())?,
        Some(Command::Doctor) => cmd::tools::doctor(),
        Some(Command::Formats) => cmd::results::formats(json),
        Some(Command::Completions { shell }) => clap_complete::generate(*shell, &mut cli::command(), "xfdr", &mut say::Out),
    }
    Ok(true)
}
