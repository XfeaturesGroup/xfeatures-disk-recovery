//! The talk from a disk to saved files, with answers prepared in advance.

use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::{Order, Talk, talk};
use crate::progress::Look;

#[derive(Clone, Default)]
struct Screen(Arc<Mutex<Vec<u8>>>);

impl Write for Screen {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn image(name: &str) -> Vec<u8> {
    let root = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let p = Path::new(&root).join(format!("../xfdr-core/tests/fixtures/{name}.img.zst"));
    let mut v = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(std::fs::File::open(p).unwrap())).unwrap().read_to_end(&mut v).unwrap();
    v
}

/// What the person sees when they answer so.
fn say(source: &Path, answers: &[&str]) -> String {
    let screen = Screen::default();
    let mut t = Talk { input: Box::new(Cursor::new(answers.join("\n") + "\n")), out: Box::new(screen.clone()), look: Look::Quiet };
    talk(&mut t, Order { source: source.to_str(), ..Default::default() }).unwrap();
    let text = String::from_utf8(screen.0.lock().unwrap().clone()).unwrap();
    println!("{text}");
    text
}

fn files(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).map(|p| if p.is_dir() { files(&p) } else { 1 }).sum()
}

#[test]
fn the_talk_leads_from_a_disk_to_files() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["ntfs", "exfat"] {
        let (img, out) = (dir.path().join(format!("{name}.img")), dir.path().join(format!("{name} rescued")));
        let before = image(name);
        std::fs::write(&img, &before).unwrap();
        let text = say(&img, &["?", "open 1", "back", "nothing-like-this", "back", "999", "all", "rescued", out.to_str().unwrap(), "", "exit"]);
        for part in [" files on ", "What should be recovered?", "Nothing like that", "There is no number 999", "Where to write?", "Type a number from the list", "Done. Recovered:"]
        {
            assert!(text.contains(part), "{name}: no “{part}” in\n{text}");
        }
        assert!(files(&out) > 3, "{name}");
        assert!(std::fs::read(&img).unwrap() == before, "{name}: the source has changed");
    }
}

#[test]
fn the_talk_ends_when_nobody_answers() {
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("ntfs.img");
    std::fs::write(&img, image("ntfs")).unwrap();
    assert!(say(&img, &["all"]).contains("Where to write?"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "nothing is written unasked");
}
