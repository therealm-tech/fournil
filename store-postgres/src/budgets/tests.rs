use super::*;
use crate::profiles::{ProfileSettings, Profiles};
use crate::providers::tests::workspace;

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn named(name: &str) -> BudgetSettings<'_> {
    BudgetSettings {
        name,
        per_ticket: Some(Usd(3.5)),
        daily: None,
    }
}

/// The settings of a profile that picks `budget` and no model.
fn picking(budget: Uuid) -> ProfileSettings {
    ProfileSettings {
        attempts: domain::budget::DEFAULT_ATTEMPTS,
        budget_id: Some(budget),
        models: std::collections::BTreeMap::new(),
    }
}

#[sqlx::test]
async fn lists_the_budgets_of_the_workspace_by_name(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let budgets = Budgets::new(pool);
    for (workspace, name) in [(acme, "small"), (acme, "large"), (globex, "theirs")] {
        budgets.create(workspace, named(name)).await.unwrap();
    }

    let page = budgets.budgets(acme, WINDOW).await.unwrap();

    let names: Vec<_> = page.items.iter().map(|b| b.budget.name.as_str()).collect();
    assert_eq!(names, ["large", "small"]);
    assert_eq!(page.total, 2);
}

#[sqlx::test]
async fn reads_back_the_amounts_a_budget_was_replaced_by(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let budgets = Budgets::new(pool);
    let id = budgets
        .create(acme, named("small"))
        .await
        .unwrap()
        .budget
        .id;
    let change = BudgetSettings {
        name: "daily",
        per_ticket: None,
        daily: Some(Usd(20.25)),
    };

    let replaced = budgets.replace(acme, id, change).await.unwrap().unwrap();

    assert_eq!(
        replaced.budget,
        Budget {
            id,
            name: "daily".into(),
            per_ticket: None,
            daily: Some(Usd(20.25)),
        }
    );
}

#[sqlx::test]
async fn refuses_a_second_budget_with_one_name(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let budgets = Budgets::new(pool);
    budgets.create(acme, named("small")).await.unwrap();

    let second = budgets.create(acme, named("small")).await;

    assert!(matches!(second, Err(BudgetError::NameTaken)), "{second:?}");
}

#[sqlx::test]
async fn refuses_to_delete_a_budget_a_profile_picks(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let budgets = Budgets::new(pool.clone());
    let id = budgets
        .create(acme, named("small"))
        .await
        .unwrap()
        .budget
        .id;
    let created = Profiles::new(pool).create(acme, "fast", &picking(id)).await;
    created.unwrap();

    let deleted = budgets.delete(acme, id).await;

    assert!(matches!(deleted, Err(BudgetError::InUse)), "{deleted:?}");
}

#[sqlx::test]
async fn neither_changes_nor_deletes_a_budget_of_another_workspace(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let budgets = Budgets::new(pool);
    let theirs = budgets.create(globex, named("small")).await.unwrap();

    let replaced = budgets.replace(acme, theirs.budget.id, named("mine")).await;
    budgets.delete(acme, theirs.budget.id).await.unwrap();

    assert_eq!(replaced.unwrap(), None);
    let kept = budgets.budget(globex, theirs.budget.id).await.unwrap();
    assert_eq!(kept, Some(theirs));
}

#[sqlx::test]
async fn goes_with_its_workspace_even_while_a_profile_picks_it(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let budgets = Budgets::new(pool.clone());
    let id = budgets
        .create(acme, named("small"))
        .await
        .unwrap()
        .budget
        .id;
    let created = Profiles::new(pool.clone())
        .create(acme, "fast", &picking(id))
        .await;
    created.unwrap();

    let deleted = sqlx::query("DELETE FROM workspaces WHERE id = $1")
        .bind(acme)
        .execute(&pool)
        .await;

    assert_eq!(deleted.unwrap().rows_affected(), 1);
    assert_eq!(budgets.budget(acme, id).await.unwrap(), None);
}

/// Runs the migrations whose version `apply` keeps.
async fn migrate(pool: &PgPool, apply: impl Fn(i64) -> bool) {
    for migration in crate::MIGRATOR.iter().filter(|m| apply(m.version)) {
        let sql = sqlx::AssertSqlSafe(migration.sql.as_str().to_owned());
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn keeps_the_dollars_each_profile_had_when_it_migrates_and_none_of_the_tokens(pool: PgPool) {
    const NAMED_BUDGETS: i64 = 20_261_229_000_000;
    migrate(&pool, |version| version < NAMED_BUDGETS).await;
    sqlx::raw_sql(
        "INSERT INTO workspaces (id, slug, display_name) \
         VALUES ('00000000-0000-0000-0000-0000000000ac', 'acme', 'Acme'); \
         INSERT INTO profiles \
         (id, workspace_id, profile_name, budget_unit, per_ticket, attempts, daily) VALUES \
         (gen_random_uuid(), '00000000-0000-0000-0000-0000000000ac', NULL, 'usd', 10, 4, 80), \
         (gen_random_uuid(), '00000000-0000-0000-0000-0000000000ac', 'fast', 'usd', 2.5, 1, NULL), \
         (gen_random_uuid(), '00000000-0000-0000-0000-0000000000ac', 'local', 'tokens', 9, 2, 9)",
    )
    .execute(&pool)
    .await
    .unwrap();

    migrate(&pool, |version| version == NAMED_BUDGETS).await;

    let acme = Uuid::from_u128(0xac);
    let profiles = Profiles::new(pool);
    let defaults = profiles.defaults(acme).await.unwrap().unwrap();
    let named = profiles.profiles(acme, WINDOW).await.unwrap().items;
    let kept: Vec<_> = std::iter::once(defaults)
        .chain(named)
        .map(|p| {
            let budget = p.budget.map(|b| (b.name, b.per_ticket, b.daily));
            (p.settings.attempts.get(), budget)
        })
        .collect();
    assert_eq!(
        kept,
        [
            (
                4,
                Some(("defaults".into(), Some(Usd(10.0)), Some(Usd(80.0))))
            ),
            (1, Some(("fast".into(), Some(Usd(2.5)), None))),
            (2, None),
        ]
    );
}
