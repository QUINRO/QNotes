/// Collects millisecond samples and reports percentiles.
#[derive(Default)]
pub struct Samples(pub Vec<f64>);

impl Samples {
    pub fn push(&mut self, ms: f64) {
        self.0.push(ms);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn percentile(&self, p: f64) -> f64 {
        if self.0.is_empty() {
            return f64::NAN;
        }
        let mut v = self.0.clone();
        v.sort_by(|a, b| a.total_cmp(b));
        let i = ((v.len() - 1) as f64 * p).round() as usize;
        v[i]
    }

    pub fn max(&self) -> f64 {
        self.0.iter().cloned().fold(f64::NAN, f64::max)
    }

    pub fn count_over(&self, limit: f64) -> usize {
        self.0.iter().filter(|&&x| x > limit).count()
    }

    pub fn summary(&self, label: &str) -> String {
        format!(
            "{label}: n={} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms",
            self.len(),
            self.percentile(0.5),
            self.percentile(0.95),
            self.percentile(0.99),
            self.max()
        )
    }
}
