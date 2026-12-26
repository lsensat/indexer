use std::collections::VecDeque;

pub fn labels(alphabet: &str, count: usize) -> Vec<String> {
    let keys: Vec<_> = alphabet.chars().collect();
    if count == 0 || keys.len() < 2 {
        return Vec::new();
    }
    let mut leaves = VecDeque::from([String::new()]);
    while leaves.len() < count.max(2) {
        let prefix = leaves.pop_front().unwrap();
        leaves.extend(keys.iter().map(|key| {
            let mut label = prefix.clone();
            label.push(*key);
            label
        }));
    }
    leaves.into_iter().take(count).collect()
}
