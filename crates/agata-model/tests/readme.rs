//! The crate README documents every diagnostic code.

use agata_model::Code;

#[test]
fn readme_lists_every_code() {
    let readme = include_str!("../README.md");
    for code in Code::ALL {
        let row = format!("| `{}` |", code.as_str());
        assert!(readme.contains(&row), "README.md has no row for {code}");
    }
}
