use crate::commit::CommitType;
use crate::repo::WorktreeInfo;
use crate::text::normalize;

pub fn slugify(text: &str) -> String {
    let mut slug = String::new();
    for c in normalize(text).chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(40);
    slug.trim_end_matches('-').to_string()
}

pub fn branch_for_task(task: &str, kind: CommitType) -> String {
    format!("{}/{}", kind.as_str(), slugify(task))
}

pub fn find_worktree_for_task<'a>(
    worktrees: &'a [WorktreeInfo],
    task: &str,
) -> Option<&'a WorktreeInfo> {
    let slug = slugify(task);
    if slug.is_empty() {
        return None;
    }
    let suffix = format!("/{slug}");
    worktrees.iter().find(|w| {
        w.branch
            .as_deref()
            .is_some_and(|b| b == slug || b.ends_with(&suffix))
    })
}
