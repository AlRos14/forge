fn main() {
    // include_dir embeds literal migration bytes. Track both edits and new
    // numbered files so incremental builds cannot keep an older schema.
    println!("cargo:rerun-if-changed=migrations");
}
