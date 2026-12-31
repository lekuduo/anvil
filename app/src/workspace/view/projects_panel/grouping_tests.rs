use super::*;

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

#[test]
fn picks_the_most_deeply_nested_project() {
    let projects = paths(&["/home/me/code", "/home/me/code/tools", "/home/me/other"]);

    assert_eq!(
        enclosing_project(Path::new("/home/me/code/tools/server"), &projects),
        Some(&projects[1])
    );
    assert_eq!(
        enclosing_project(Path::new("/home/me/code/warp"), &projects),
        Some(&projects[0])
    );
    assert_eq!(
        enclosing_project(Path::new("/home/me/other"), &projects),
        Some(&projects[2])
    );
}

#[test]
fn does_not_match_a_sibling_that_shares_a_name_prefix() {
    let projects = paths(&["/home/me/code"]);

    assert_eq!(
        enclosing_project(Path::new("/home/me/code-old"), &projects),
        None
    );
    assert_eq!(enclosing_project(Path::new("/home/me"), &projects), None);
}

#[test]
fn labels_show_a_location_only_for_ambiguous_names() {
    let projects = paths(&[
        "/home/me/one/web",
        "/home/me/two/web",
        "/home/me/api",
        "/home/me",
        "/",
    ]);
    let labels = project_labels(&projects, Some(Path::new("/home/me")));

    let labels: Vec<_> = labels
        .iter()
        .map(|label| (label.name.as_str(), label.location.as_deref()))
        .collect();
    assert_eq!(
        labels,
        vec![
            ("web", Some("~/one")),
            ("web", Some("~/two")),
            ("api", None),
            ("~", None),
            ("/", None),
        ]
    );
}
