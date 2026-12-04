use crate::test_variants::Test;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shard {
    index: usize,
    count: usize,
}

impl Shard {
    pub(crate) fn from_args(args: &[String]) -> Result<Option<Self>, String> {
        let Some(value) = args.iter().find_map(|arg| arg.strip_prefix("--shard=")) else {
            return Ok(None);
        };
        let usage = || format!("--shard={value} must be INDEX/COUNT with 1 <= INDEX <= COUNT");
        let (index, count) = value.split_once('/').ok_or_else(usage)?;
        let Ok(index) = index.parse::<usize>() else {
            return Err(usage());
        };
        let Ok(count) = count.parse::<usize>() else {
            return Err(usage());
        };
        if index == 0 || index > count {
            return Err(usage());
        }
        Ok(Some(Self { index, count }))
    }

    pub(crate) fn select(self, mut tests: Vec<Test>) -> Vec<Test> {
        tests.sort_unstable_by(|left, right| left.url.cmp(&right.url));
        tests
            .into_iter()
            .enumerate()
            .filter(|(position, _)| position % self.count == self.index - 1)
            .map(|(_, test)| test)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn tests_named(urls: &[&str]) -> Vec<Test> {
        urls.iter()
            .map(|url| Test {
                path: PathBuf::from(url),
                url: (*url).to_string(),
            })
            .collect()
    }

    #[test]
    fn parses_index_and_count() {
        assert_eq!(Shard::from_args(&args(&["css", "--no-pngs"])), Ok(None));
        assert_eq!(
            Shard::from_args(&args(&["--shard=2/4", "css"])),
            Ok(Some(Shard { index: 2, count: 4 }))
        );
    }

    #[test]
    fn rejects_out_of_range_or_malformed_values() {
        for value in [
            "--shard=0/4",
            "--shard=5/4",
            "--shard=1",
            "--shard=a/4",
            "--shard=1/0",
        ] {
            assert!(Shard::from_args(&args(&[value])).is_err(), "{value}");
        }
    }

    #[test]
    fn shards_cover_every_test_exactly_once() {
        let urls = [
            "css/b.html",
            "svg/a.svg",
            "css/a.html",
            "css/c.html",
            "svg/b.svg",
        ];
        let mut selected: Vec<String> = (1..=3)
            .flat_map(|index| {
                Shard { index, count: 3 }
                    .select(tests_named(&urls))
                    .into_iter()
                    .map(|test| test.url)
            })
            .collect();
        selected.sort_unstable();
        let mut expected = urls.map(str::to_string).to_vec();
        expected.sort_unstable();
        assert_eq!(selected, expected);
    }

    #[test]
    fn neighbouring_tests_go_to_different_shards() {
        let first = Shard { index: 1, count: 2 }.select(tests_named(&["c", "a", "d", "b"]));
        let urls: Vec<_> = first.into_iter().map(|test| test.url).collect();
        assert_eq!(urls, ["a", "c"]);
    }
}
