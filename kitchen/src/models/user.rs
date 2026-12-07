use laravel::auth::{Authenticatable, RememberToken, policy};
use laravel::hash::PasswordHash;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::config::github::GitHub;

/// A person who signed in with GitHub, found again by their GitHub ID: a login can be renamed.
#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: u64,
    pub github_id: u64,
    #[auth(username)]
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(skip)]
    pub password: Option<PasswordHash>,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    /// When GitHub last said that the person is an active member of the organization.
    pub membership_confirmed_at: Option<Timestamp>,
    /// When the Kitchen last tried to ask GitHub that, whatever came of it.
    pub membership_asked_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl User {
    pub fn is_kitchen_admin(&self) -> bool {
        laravel::config()
            .section::<GitHub>()
            .admins
            .iter()
            .any(|admin| admin.trim().eq_ignore_ascii_case(&self.login))
    }
}

/// Abilities over the whole Kitchen, as opposed to one repository's.
pub struct KitchenPolicy;

#[policy]
impl KitchenPolicy {
    pub fn administer(user: &User) -> bool {
        user.is_kitchen_admin()
    }
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            github_id: fake.unique().number(1_u64..1_000_000_000),
            login: fake.unique().user_name(),
            name: fake.name(),
        })
    }
}
