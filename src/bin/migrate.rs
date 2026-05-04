use sqlx::postgres::PgPoolOptions;

#[tokio::main]
async fn main() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("Failed to connect to Postgres");

    println!("Running migrations...");
    sqlx::query(include_str!("../../migrations/001_init.sql"))
        .execute(&pool)
        .await
        .expect("Migration failed");

    println!("Done.");
}
