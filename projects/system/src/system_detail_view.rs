#[orca::object(copy, verbatim)]
pub struct ChartPoint {
    pub x: f32,
    pub y: f32,
}

#[orca::object(aliases = snake)]
pub struct ChartSeries {
    #[orca(description = "Pre-scaled SVG-space points, ordered oldest → newest.")]
    pub points: Vec<ChartPoint>,
    #[orca(
        description = "Indices into `points` where a gap exists. `gaps[i] = N` means the renderer should break the path between `points[N-1]` and `points[N]`."
    )]
    pub gaps: Vec<usize>,
    #[orca(
        description = "Evenly-spaced relative-time labels for the x axis (e.g. `[\"-5m\", \"-3m\", \"-1m\", \"now\"]`). Length 0 when the series has fewer than 2 points."
    )]
    pub x_axis_labels: Vec<String>,
    #[orca(
        description = "Y-axis ceiling used for scaling. Clamped to a floor of 1.0 to avoid div-by-zero on flat-zero series."
    )]
    pub vmax: f32,
    #[orca(
        description = "Most recent raw value (pre-scaling). `None` when the series is empty or every sample lacked this metric. Lets the client render a \"current value\" label without re-fetching the raw history."
    )]
    pub last_value: Option<f32>,
}

#[orca::object(verbatim)]
pub struct GpuSeries {
    pub name: String,
    pub utilization: ChartSeries,
    pub memory: ChartSeries,
}

#[orca::object(aliases = snake)]
pub struct SystemChartsView {
    pub cpu: ChartSeries,
    pub mem: ChartSeries,
    #[orca(
        description = "1-min load average normalised to a 0–100% scale. Empty series until the history ring starts retaining a load field — `SystemHistoryPoint` does not record it today, so the points vector is always empty here."
    )]
    pub load: ChartSeries,
    pub gpus: Vec<GpuSeries>,
    pub samples_count: usize,
    #[orca(
        description = "Time span between earliest and latest sample (seconds). Zero when the series has fewer than 2 points."
    )]
    pub window_secs: i64,
}

#[cfg(test)]
mod tests {}
