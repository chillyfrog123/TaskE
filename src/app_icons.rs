//! Background, per-window icon cache shared by the startup and process lists.
pub(crate) mod names;
mod native;
mod shortcut;
pub use native::startup_path;

use crate::TaskE;
use gpui::{Context, RenderImage};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
};

const CACHE_SIZE: usize = 512;
const BATCH_SIZE: usize = 16;

#[derive(Default)]
pub struct AppIcons {
    // A cached None suppresses duplicate requests for pending or missing icons.
    entries: HashMap<Arc<Path>, Option<Arc<RenderImage>>>,
    ready: VecDeque<Arc<Path>>,
    pending: VecDeque<Arc<Path>>,
    loading: bool,
}

impl AppIcons {
    pub fn get(&mut self, path: &Path, cx: &mut Context<TaskE>) -> Option<Arc<RenderImage>> {
        if let Some(icon) = self.entries.get(path) {
            return icon.clone();
        }
        if path.as_os_str().is_empty() || self.pending.len() >= CACHE_SIZE {
            return None;
        }
        let path: Arc<Path> = path.into();
        self.entries.insert(path.clone(), None);
        self.pending.push_back(path);
        if self.loading {
            return None;
        }
        self.loading = true;
        // Defer until visible rows have enqueued their paths. One background
        // batch at a time prevents an initial redraw per icon or a thread burst.
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(batch) = this.update(cx, |app, _| app.icons.take_batch()) else {
                    break;
                };
                if batch.is_empty() {
                    break;
                }
                let results = cx
                    .background_executor()
                    .spawn(async move {
                        batch
                            .into_iter()
                            .map(|path| {
                                let icon = native::load(&path).map(|pixels| {
                                    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
                                });
                                (path, icon)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                if this
                    .update(cx, |app, cx| {
                        let icons = &mut app.icons;
                        for (path, icon) in results {
                            icons.entries.insert(path.clone(), icon);
                            icons.ready.push_back(path);
                        }
                        while icons.ready.len() > CACHE_SIZE {
                            let old = icons.ready.pop_front().unwrap();
                            if let Some(Some(image)) = icons.entries.remove(&old) {
                                cx.drop_image(image, None);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        None
    }

    fn take_batch(&mut self) -> Vec<Arc<Path>> {
        let n = self.pending.len().min(BATCH_SIZE);
        self.loading = n != 0;
        self.pending.drain(..n).collect()
    }
}
