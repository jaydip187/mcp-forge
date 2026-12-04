// `sqlx::migrate!` embeds the migration files at compile time; rebuild when
// one is added or changed.
fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
    println!("cargo:rerun-if-changed=../../migrations-pg");
}
