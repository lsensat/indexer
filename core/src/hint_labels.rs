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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_unique_and_none_is_a_prefix_of_another() {
        for count in [1, 2, 3, 4, 7, 26, 27, 200, 700] {
            let labels = labels("ASDF", count);
            assert_eq!(labels.len(), count);
            for (index, label) in labels.iter().enumerate() {
                assert!(
                    labels
                        .iter()
                        .enumerate()
                        .all(|(other, next)| other == index || !next.starts_with(label)),
                    "{label} is ambiguous among {count}"
                );
            }
        }
    }

    #[test]
    fn short_lists_use_single_keys_and_unusable_input_gives_none() {
        assert_eq!(labels("ASDF", 3), ["A", "S", "D"]);
        assert!(labels("ASDF", 0).is_empty());
        assert!(labels("A", 5).is_empty());
    }
}
