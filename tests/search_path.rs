use std::ffi::OsString;

use hai::search_path::with_homebrew;

#[test]
fn what_homebrew_installs_is_found_after_what_the_path_already_names() {
    let path = with_homebrew(OsString::from("/usr/bin:/bin"));
    assert_eq!(path, "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin");
}
