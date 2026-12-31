use std::collections::HashMap;
use std::path::{Path, PathBuf};

use warp_util::path::user_friendly_path;

/// Returns the most deeply nested project that contains `directory`.
pub fn enclosing_project<'a>(directory: &Path, projects: &'a [PathBuf]) -> Option<&'a PathBuf> {
    projects
        .iter()
        .filter(|project| directory.starts_with(project))
        .max_by_key(|project| project.components().count())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectLabel {
    pub name: String,
    /// The parent directory, set only when another project has the same name.
    pub location: Option<String>,
}

/// Returns one label per project, in order.
pub fn project_labels(projects: &[PathBuf], home: Option<&Path>) -> Vec<ProjectLabel> {
    let names: Vec<_> = projects
        .iter()
        .map(|project| project_name(project, home))
        .collect();
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *name_counts.entry(name).or_default() += 1;
    }

    projects
        .iter()
        .zip(&names)
        .map(|(project, name)| ProjectLabel {
            name: name.clone(),
            location: (name_counts[name.as_str()] > 1)
                .then(|| project.parent().map(|parent| display_path(parent, home)))
                .flatten(),
        })
        .collect()
}

pub fn display_path(path: &Path, home: Option<&Path>) -> String {
    user_friendly_path(&path.to_string_lossy(), home.and_then(Path::to_str)).into_owned()
}

fn project_name(project: &Path, home: Option<&Path>) -> String {
    project
        .file_name()
        .filter(|_| Some(project) != home)
        .map_or_else(
            || display_path(project, home),
            |name| name.to_string_lossy().into_owned(),
        )
}

#[cfg(test)]
#[path = "grouping_tests.rs"]
mod tests;
