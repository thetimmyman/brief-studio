mod media;

use media::{intervals, note_indices, soundtrack, RATE};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict, PyList},
};

#[pyfunction]
fn script<'py>(
    cut: &Bound<'py, PyAny>,
    notes: &Bound<'py, PyList>,
) -> PyResult<Bound<'py, PyDict>> {
    let py = cut.py();
    let chapters = cut.getattr("chapters")?;
    let title: String = cut.getattr("film")?.getattr("title")?.extract()?;
    let label: String = cut.getattr("label")?.extract()?;
    let seconds: f64 = cut.getattr("seconds")?.extract()?;
    let starts: Vec<f64> = chapters
        .try_iter()?
        .map(|chapter| chapter?.get_item("start")?.extract())
        .collect::<PyResult<_>>()?;
    let times: Vec<f64> = notes
        .iter()
        .map(|note| note.getattr("at")?.extract())
        .collect::<PyResult<_>>()?;
    let groups = note_indices(&starts, seconds, &times);
    let round = py.import("builtins")?.getattr("round")?;
    let scenes = PyList::empty(py);
    for (i, group) in groups.into_iter().enumerate() {
        let chapter = chapters.get_item(i)?;
        let mut headline: String = chapter.get_item("title")?.extract()?;
        let text: String = chapter.get_item("text")?.extract()?;
        let time: String = chapter.get_item("time")?.extract()?;
        if i == 0 {
            headline.clone_from(&title);
        } else if headline.starts_with("Scene ") {
            let first = text.split('\n').next().unwrap_or_default();
            if (1..=72).contains(&first.chars().count()) {
                headline = first.to_owned();
            }
        }
        let items = PyList::empty(py);
        for index in group {
            let note = notes.get_item(index)?;
            let item = PyDict::new(py);
            item.set_item("text", note.getattr("text")?)?;
            item.set_item("done", note.getattr("done")?)?;
            let offset = times[index] - starts[i];
            if offset <= 0.0 {
                item.set_item("at", 0)?;
            } else {
                // Match the editor's decimal rounding for binary float ties.
                item.set_item("at", round.call1((offset, 3))?)?;
            }
            items.append(item)?;
        }
        let scene = PyDict::new(py);
        scene.set_item("id", format!("s{}", i + 1))?;
        scene.set_item("layout", if i == 0 { "cover" } else { "decision" })?;
        scene.set_item("title", headline)?;
        scene.set_item("say", text)?;
        scene.set_item("notes", items)?;
        scene.set_item("source", format!("{title} / {label} / {time}"))?;
        scenes.append(scene)?;
    }
    let draft = PyDict::new(py);
    draft.set_item("version", 1)?;
    draft.set_item("title", title)?;
    draft.set_item("theme", "Harbor")?;
    draft.set_item("scenes", scenes)?;
    Ok(draft)
}

#[pyfunction]
#[pyo3(signature=(starts, seconds, frames=None))]
fn timeline(starts: Vec<f64>, seconds: f64, frames: Option<usize>) -> PyResult<Vec<usize>> {
    intervals(&starts, seconds, frames).map_err(PyValueError::new_err)
}

#[pyfunction]
fn sound<'py>(
    pcm: &Bound<'py, PyBytes>,
    first: usize,
    last: usize,
    text: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let py = pcm.py();
    let pcm_bytes = pcm.as_bytes();
    let data = py.detach(|| soundtrack(pcm_bytes, first, last))?;
    let audio = PyDict::new(py);
    audio.set_item("data", data)?;
    audio.set_item("text", text)?;
    audio.set_item("seconds", (last - first) as f64 / RATE as f64)?;
    audio.set_item("provider", "Movie soundtrack")?;
    audio.set_item("cues", PyList::empty(py))?;
    Ok(audio)
}

#[pymodule]
fn brief_scenes(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("RATE", RATE)?;
    m.add_function(wrap_pyfunction!(script, m)?)?;
    m.add_function(wrap_pyfunction!(timeline, m)?)?;
    m.add_function(wrap_pyfunction!(sound, m)?)?;
    Ok(())
}
