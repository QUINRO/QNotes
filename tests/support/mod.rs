use std::fmt::Write as _;

pub fn pdf_fixture() -> String {
    let mut pdf = "%PDF-1.4\n".to_owned();
    let mut offsets = vec![];
    let content = "0 0 0 rg 10 10 80 80 re f\n";
    for (index, value) in [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ),
    ]
    .into_iter()
    .enumerate()
    {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{value}\nendobj", index + 1).expect("write to string");
    }
    let start = pdf.len();
    pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        writeln!(pdf, "{offset:010} 00000 n ").expect("write to string");
    }
    write!(
        pdf,
        "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    )
    .expect("write to string");
    pdf
}
