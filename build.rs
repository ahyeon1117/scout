fn main() {
    println!("cargo:rerun-if-changed=assets/scout.ico");

    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/scout.ico");
        res.set("ProductName", "Scout");
        res.set("FileDescription", "Scout — 초고속 디스크 분석기 & 파일 검색");
        res.set("CompanyName", "Scout");
        res.set("LegalCopyright", "Copyright (c) Scout");
        if let Err(err) = res.compile() {
            panic!("failed to compile Windows resource: {err}");
        }
    }
}
