fn main() {
    // 模板内容通过 include_dir 嵌入，模板变化时需要重新编译。
    println!("cargo:rerun-if-changed=../../template");
}
