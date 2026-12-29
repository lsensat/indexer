//! The app registrations compiled into a build, so that signing in goes straight to the
//! browser. They come from environment variables at build time and are never committed.
//! Desktop apps cannot keep them secret, which Google and Microsoft allow for: each
//! sign-in is protected by PKCE.

/// A build system passes unset variables as empty strings.
fn set(value: Option<&'static str>) -> Option<&'static str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// The client id and secret of a Google "Desktop app".
pub fn google() -> Option<(&'static str, &'static str)> {
    Some((
        set(option_env!("INDEXER_GOOGLE_CLIENT_ID"))?,
        set(option_env!("INDEXER_GOOGLE_CLIENT_SECRET"))?,
    ))
}

pub fn microsoft() -> Option<&'static str> {
    set(option_env!("INDEXER_MICROSOFT_CLIENT_ID"))
}

pub fn slack() -> Option<&'static str> {
    set(option_env!("INDEXER_SLACK_CLIENT_ID"))
}

/// The application id for Teams and, for a single organization, its tenant.
pub fn teams() -> Option<(&'static str, Option<&'static str>)> {
    Some((
        set(option_env!("INDEXER_TEAMS_CLIENT_ID"))?,
        set(option_env!("INDEXER_TEAMS_TENANT_ID")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_build_variables_count_as_unset() {
        assert_eq!(set(None), None);
        assert_eq!(set(Some("  ")), None);
        assert_eq!(set(Some(" id ")), Some("id"));
    }
}
