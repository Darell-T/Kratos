use kratos_protocol::Provider;

const TITLE_LIMIT: usize = 60;

pub fn task_title(text: &str) -> String {
    let first = text
        .lines()
        .map(|line| {
            let printable: String = line
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect();
            printable
                .trim_start_matches('#')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .find(|line| !line.is_empty())
        .unwrap_or_else(|| "Task".to_owned());
    if first.chars().count() <= TITLE_LIMIT {
        return first;
    }
    let cut: String = first.chars().take(TITLE_LIMIT - 3).collect();
    format!("{}...", cut.trim_end())
}

pub fn commit_subject(title: &str, round: u32) -> String {
    format!("{title} (round {round})")
}

const SLUG_LIMIT: usize = 40;

pub fn branch_name(provider: Provider, title: &str, taken: &[String]) -> String {
    let mut slug = String::new();
    for character in title.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.chars().take(SLUG_LIMIT).collect();
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "task" } else { slug };
    let base = format!("{}/{slug}", provider.as_str());
    if !taken.contains(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or(base)
}
