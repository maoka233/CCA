use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIdentity {
    pub profile_id: String,
    pub subject: Option<String>,
    pub email: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityMatch {
    SameUser,
    DifferentUser,
    Ambiguous,
}

impl AccountIdentity {
    pub fn compare_user(&self, other: &Self) -> IdentityMatch {
        match (&self.subject, &other.subject) {
            (Some(left), Some(right)) => {
                if left == right {
                    return IdentityMatch::SameUser;
                }
                return IdentityMatch::DifferentUser;
            }
            _ => {}
        }

        match (&self.email, &other.email) {
            (Some(left), Some(right)) => {
                if left.eq_ignore_ascii_case(right) {
                    IdentityMatch::SameUser
                } else {
                    IdentityMatch::DifferentUser
                }
            }
            _ => IdentityMatch::Ambiguous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(
        profile_id: &str,
        subject: Option<&str>,
        email: Option<&str>,
        workspace: Option<&str>,
    ) -> AccountIdentity {
        AccountIdentity {
            profile_id: profile_id.into(),
            subject: subject.map(str::to_owned),
            email: email.map(str::to_owned),
            workspace_id: workspace.map(str::to_owned),
        }
    }

    #[test]
    fn same_workspace_different_subject_is_not_same_user() {
        let a = identity("a", Some("user-a"), Some("a@example.com"), Some("team-1"));
        let b = identity("b", Some("user-b"), Some("b@example.com"), Some("team-1"));
        assert_eq!(a.compare_user(&b), IdentityMatch::DifferentUser);
    }
}
