use std::fs;

use app::assets::unpack;

#[test]
fn unpack_writes_missing_files_and_replaces_changed_ones() {
    let base = std::env::temp_dir().join(format!("kitchen-unpack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);

    unpack(
        &base,
        &[("public/build/app.js", b"one"), ("resources/views/app.html", b"view")],
    )
    .unwrap();
    assert_eq!(fs::read(base.join("public/build/app.js")).unwrap(), b"one");
    assert_eq!(fs::read(base.join("resources/views/app.html")).unwrap(), b"view");

    unpack(&base, &[("public/build/app.js", b"two")]).unwrap();
    assert_eq!(fs::read(base.join("public/build/app.js")).unwrap(), b"two");
    assert_eq!(fs::read_dir(base.join("public/build")).unwrap().count(), 1);

    fs::remove_dir_all(&base).unwrap();
}
