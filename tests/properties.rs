//! Random folder trees must survive a round trip.

mod common;

use std::collections::BTreeMap;
use std::fs;

use common::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Tree {
    File(Vec<u8>, u32),
    Link(String),
    Folder(BTreeMap<String, Tree>),
}

fn contents() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..200),
        (any::<u8>(), 0..3_000_000usize).prop_map(|(b, n)| vec![b; n]),
        (any::<u64>(), 0..2_500_000usize).prop_map(|(s, n)| noise(s, n)),
        (any::<u64>(), 0..2_500_000usize)
            .prop_map(|(s, n)| noise(s, n).iter().map(|b| b % 7).collect()),
    ]
}

fn tree() -> impl Strategy<Value = Tree> {
    let leaf = prop_oneof![
        6 => (contents(), 0o400..=0o777u32).prop_map(|(d, m)| Tree::File(d, m | 0o400)),
        1 => "[a-z]{1,8}".prop_map(Tree::Link),
    ];
    leaf.prop_recursive(4, 24, 6, |inner| {
        // Lower case only: macOS treats `A` and `a` as one name.
        proptest::collection::btree_map("[a-z0-9 ._\\-日é🎉]{1,12}", inner, 0..6).prop_map(
            |items| {
                let real = |name: &str| {
                    // Windows drops a dot or space at the end.
                    !matches!(name, "." | "..") && (cfg!(unix) || !name.ends_with(['.', ' ']))
                };
                Tree::Folder(items.into_iter().filter(|(n, _)| real(n)).collect())
            },
        )
    })
}

fn build(at: &std::path::Path, tree: &Tree) {
    match tree {
        Tree::File(data, mode) => {
            fs::write(at, data).unwrap();
            // The usual limit on new files, so the result can be compared exactly.
            chmod(at, mode & !0o022);
        }
        Tree::Link(target) => symlink(target, at),
        Tree::Folder(items) => {
            fs::create_dir(at).unwrap();
            for (name, item) in items {
                build(&at.join(name), item);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    #[test]
    fn any_tree_survives(tree in tree()) {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("root");
        build(&source, &Tree::Folder([("x".to_owned(), tree)].into()));
        let archive = dir.path().join("a.zip");
        zip(&archive, std::slice::from_ref(&source)).unwrap();
        let to = dir.path().join("to");
        fs::create_dir(&to).unwrap();
        let extracted = unzip(&archive, &to).unwrap();
        prop_assert!(extracted.notes.is_empty(), "{:?}", extracted.notes);
        prop_assert!(snapshot(&extracted.path) == snapshot(&source));
    }
}
