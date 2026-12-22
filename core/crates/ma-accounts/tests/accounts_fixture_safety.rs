//! Fixture ownership safety for the accounts integration tests.
//!
//! Creates an unrelated directory at a name the fixture helper will try, then
//! proves the helper leaves it and its contents untouched and chooses another
//! unique name. Also proves cleanup removes only the directory the helper
//! created.

mod common;

use common::{fixture_base, TestRoot};

#[test]
fn an_existing_unrelated_fixture_directory_is_never_removed() {
    let base = fixture_base();
    std::fs::create_dir_all(&base).expect("create fixture base");

    let collision = common::unique_suffix();
    let sentinel = base.join(format!("sentinel-{}-{collision}", std::process::id()));
    std::fs::create_dir(&sentinel).expect("create unrelated fixture directory exclusively");
    let marker = sentinel.join("unrelated-data.txt");
    std::fs::write(&marker, b"must survive").expect("write unrelated fixture data");

    let suffixes = [collision, common::unique_suffix()];
    let mut suffix_iter = suffixes.into_iter();
    let root = TestRoot::create_with_suffixes("sentinel", || {
        suffix_iter.next().expect("suffix available")
    });

    assert_ne!(root.path(), sentinel, "collision must choose another name");
    assert_eq!(
        std::fs::read(&marker).expect("unrelated fixture data still readable"),
        b"must survive",
        "an existing unrelated fixture directory must remain untouched"
    );

    let owned = root.path().to_path_buf();
    std::fs::write(owned.join("owned-data.txt"), b"remove with owner").expect("write owned data");
    drop(root);
    assert!(
        !owned.exists(),
        "cleanup removes the directory created by this test"
    );
    assert!(
        sentinel.exists(),
        "cleanup must not touch the unrelated fixture directory"
    );

    // The sentinel was created by this test, so this test may remove it.
    std::fs::remove_dir_all(&sentinel).expect("remove test-owned sentinel");
}
