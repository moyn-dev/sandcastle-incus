use std::fs;
use std::path::PathBuf;
use std::thread;

use app::assets::{Needs, needs, unpack};

fn empty_base(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("kitchen-unpack-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    base
}

#[test]
fn unpack_writes_missing_files_and_replaces_changed_ones() {
    let base = empty_base("replace");

    unpack(
        &base,
        &[("public/build/app.js", b"one"), ("resources/views/app.html", b"view")],
    )
    .unwrap();
    assert_eq!(fs::read(base.join("public/build/app.js")).unwrap(), b"one");
    assert_eq!(fs::read(base.join("resources/views/app.html")).unwrap(), b"view");

    unpack(
        &base,
        &[("public/build/app.js", b"two"), ("resources/views/app.html", b"view")],
    )
    .unwrap();
    assert_eq!(fs::read(base.join("public/build/app.js")).unwrap(), b"two");

    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_file_removed_between_versions_disappears() {
    let base = empty_base("removed");

    unpack(
        &base,
        &[
            ("public/build/app-old.js", b"old"),
            ("resources/views/gone.html", b"gone"),
            ("resources/views/app.html", b"view"),
        ],
    )
    .unwrap();
    unpack(
        &base,
        &[
            ("public/build/app-new.js", b"new"),
            ("resources/views/app.html", b"view"),
        ],
    )
    .unwrap();

    assert!(!base.join("public/build/app-old.js").exists());
    assert!(!base.join("resources/views/gone.html").exists());
    assert_eq!(fs::read(base.join("public/build/app-new.js")).unwrap(), b"new");
    assert_eq!(fs::read(base.join("resources/views/app.html")).unwrap(), b"view");

    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_file_it_did_not_write_is_kept() {
    let base = empty_base("foreign");
    fs::create_dir_all(base.join("public/build")).unwrap();
    fs::write(base.join("public/robots.txt"), b"mine").unwrap();
    fs::write(base.join("public/build/extra.js"), b"mine").unwrap();

    unpack(&base, &[("public/build/app.js", b"one")]).unwrap();
    unpack(&base, &[("public/build/app2.js", b"two")]).unwrap();

    assert_eq!(fs::read(base.join("public/robots.txt")).unwrap(), b"mine");
    assert_eq!(fs::read(base.join("public/build/extra.js")).unwrap(), b"mine");
    assert!(!base.join("public/build/app.js").exists());

    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_staged_file_left_by_a_crashed_unpack_is_removed() {
    let base = empty_base("staged");
    unpack(&base, &[("public/build/app.js", b"one")]).unwrap();
    fs::write(base.join("public/build/app.js.unpacking"), b"half").unwrap();

    unpack(&base, &[("public/build/app.js", b"one")]).unwrap();

    let names: Vec<_> = fs::read_dir(base.join("public/build"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["app.js"]);

    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn two_unpacks_at_once_both_succeed() {
    let base = empty_base("concurrent");
    let files: Vec<(String, Vec<u8>)> = (0..200)
        .map(|n| (format!("public/build/{n}.js"), vec![b'x'; 4096]))
        .collect();

    let workers: Vec<_> = (0..2)
        .map(|_| {
            let base = base.clone();
            let files = files.clone();
            thread::spawn(move || {
                let files: Vec<(&str, &[u8])> = files
                    .iter()
                    .map(|(path, contents)| (path.as_str(), contents.as_slice()))
                    .collect();
                unpack(&base, &files)
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap().unwrap();
    }

    assert_eq!(fs::read_dir(base.join("public/build")).unwrap().count(), 200);

    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn only_the_server_queue_worker_and_scheduler_need_the_pages() {
    let none: [&str; 0] = [];
    assert_eq!(needs(none), Needs::PagesAndStorage);
    assert_eq!(needs(["-v"]), Needs::PagesAndStorage);
    assert_eq!(needs(["serve"]), Needs::PagesAndStorage);
    assert_eq!(needs(["queue:work"]), Needs::PagesAndStorage);
    assert_eq!(needs(["schedule:work"]), Needs::PagesAndStorage);

    assert_eq!(needs(["migrate", "--force"]), Needs::Storage);

    assert_eq!(needs(["--help"]), Needs::Nothing);
    assert_eq!(needs(["-V"]), Needs::Nothing);
    assert_eq!(needs(["serve", "--help"]), Needs::Nothing);
    assert_eq!(needs(["list"]), Needs::Nothing);
    assert_eq!(needs(["key:generate", "--show"]), Needs::Nothing);
}
