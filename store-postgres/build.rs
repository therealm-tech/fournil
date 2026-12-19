// `sqlx::migrate!` reads the migrations itself: without this, a new one is not embedded.
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=migrations");
}
