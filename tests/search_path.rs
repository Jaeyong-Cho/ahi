use std::ffi::OsString;

use ahi::search_path::with_homebrew;

#[test]
fn what_homebrew_installs_is_found_after_what_the_path_already_names() {
    let path = with_homebrew(OsString::from("/usr/bin:/bin"));
    assert_eq!(path, "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin");
}

#[cfg(unix)]
#[test]
fn what_is_installed_for_the_user_alone_is_found_last() {
    use ahi::search_path::with_local_bin;
    use std::path::Path;

    let path = with_local_bin(OsString::from("/usr/bin:/bin"), Path::new("/home/me"));
    assert_eq!(path, "/usr/bin:/bin:/home/me/.local/bin");
}
