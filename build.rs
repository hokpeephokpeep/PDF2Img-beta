fn main() {
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon/pdf.ico");
        res.set("ProductName", "PDF2Img-Beta");
        res.set("FileDescription", "PDF2Img-Beta");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {}", e);
        }
    }
}
