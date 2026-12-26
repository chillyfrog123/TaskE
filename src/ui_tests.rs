//! Direct3D smoke test. All input is dispatched inside a hidden GPUI window.
//! Only the test's own temporary preferences and history are used.
use super::*;
use crate::{
    chart::Metric,
    clocks::{Clocks, MemoryInfo},
    metrics::{Adapter, GpuSample, Hardware, Sample},
    processes::{Process, Usage},
};
use core::prelude::v1::test;
use std::sync::{Arc, Mutex};

// Keep the menu test usable on desktops where Windows denies service enumeration.
pub(super) fn service_fixture(error: String) -> Result<Vec<inventory::Service>, String> {
    if !error.contains("(os error 5)") {
        return Err(error);
    }
    eprintln!("Using sample service rows because enumeration failed: {error}");
    Ok((1..=24).map(|id| inventory::Service {
        name: format!("TaskE.Test.{id}"),
        display: format!("Sample service {id}"),
        status: "Running",
        pid: 0,
        can_stop: true,
        group: "Test".into(),
    }).collect())
}

fn data(dir: &std::path::Path) -> monitor::Shared {
    let mut history = history::History::open(dir, vec!["integrated".into(), "discrete".into()]);
    let now = jiff::Timestamp::now().as_second();
    for t in -42899..=300 {
        let v = |factor: f32| ((t as f32 * factor).sin() + 1.) * 0.5;
        let base = Sample {
            at: now - 300 + t,
            cpu: 12. + v(0.65) * 13. + v(1.7) * 6. + v(0.22).powi(10) * 32.,
            gpu: 23. + v(0.3) * 10. + v(1.3) * 5.,
            ram: 56. + v(0.13) * 2.,
            disk: 3. + v(0.7).powi(8) * 18.,
            rx: 1.55e6 * v(0.45) + 5e5 * v(1.3),
            tx: 2.2e5 * v(1.7),
            read: 1.4e6,
            write: 2.1e6,
        };
        history.push(history::Frame {
            gpus: smallvec::smallvec![
                GpuSample {
                    usage: v(0.9) * 12.,
                    memory: 0.6e9 + v(0.12) * 2e8
                },
                GpuSample {
                    usage: base.gpu,
                    memory: 5.0e9 + v(0.25) * 9e8
                }
            ],
            ..base.into()
        });
    }
    let latest = history.samples().back().cloned();
    let mut power = crate::power::History::default();
    let clock = Instant::now();
    for i in 0..60 {
        let watts = 125. + (i as f64 * 0.2).sin() * 30.;
        let reading = crate::power::Reading {
            watts,
            parts: vec![
                crate::power::Component {
                    name: "CPU package".into(),
                    watts: 35.,
                    measured: false,
                    average_watts: None,
                },
                crate::power::Component {
                    name: "NVIDIA GeForce RTX 5070 Ti".into(),
                    watts: watts - 65.,
                    measured: true,
                    average_watts: None,
                },
                crate::power::Component {
                    name: "Other components & losses".into(),
                    watts: 30.,
                    measured: false,
                    average_watts: None,
                },
            ],
        };
        power.record(
            Some(reading),
            now * 1000 - (59 - i) * 1000,
            clock + Duration::from_secs(i as u64),
            2.,
        );
    }
    Arc::new(Mutex::new(monitor::State {
        internet: {
            let mut traffic=crate::internet::History::open(dir);
            traffic.record(&[("a".into(),"Wi-Fi".into(),250000,20000),("b".into(),"Ethernet".into(),0,0),("".into(),"".into(),250000,20000)],Ok(vec![(1,"Browser.exe".into(),150000)]),None,dir);
            traffic
        },
        history,
        power,
        latest,
        processes: None,
        memory: MemoryInfo {
            layout: "2×16 GB".into(),
            kind: "DDR5",
            speed: Some(5600),
        },
        clocks: Clocks {
            cpu_mhz: 3860.,
            gpus: vec![(300., f32::NAN), (2137., 14001.)],
        },
        hardware: Hardware {
            cpu: "12th Gen Intel(R) Core(TM) i5-12600K".into(),
            adapters: vec![
                Adapter {
                    id: "integrated".into(),
                    name: "Intel(R) UHD Graphics 770".into(),
                    shared: true,
                    capacity: 17_019_646_720,
                    ..Default::default()
                },
                Adapter {
                    id: "discrete".into(),
                    name: "NVIDIA GeForce RTX 5070 Ti".into(),
                    capacity: 17_179_869_184,
                    ..Default::default()
                },
            ],
            disk: "KINGSTON SFYRD2000G".into(),
            network: "Ethernet".into(),
            ram_bytes: 34_039_293_440,
        },
    }))
}

// Never use a real process as a menu target. Exercise unsupported counters
// alongside zero, fractional and high readings, including long names.
fn process_rows() -> Vec<Process> {
    let rows = [
        ("Taskmgr.exe", 18.2, 3024, 23.7, 624_000., 4_870_000.),
        ("Browser.exe", 9.1, 1420, 3.2, 122_800., 256_000.),
        ("Desktop Window Manager", 2.4, 195, 4.1, 0., 0.),
        ("Music.exe", 1.2, 216, 0.1, 0., 3_120.),
        ("Search.exe", 0.4, 79, 0., 2_104_500., 0.),
        ("Application Frame Host", 0., 18, 0., 0., 0.),
        ("Background transfer service", 0.2, 12, 0., 0., 1024.),
        ("Audio Device Graph Isolation", 0.9, 48, 0., 0., 0.),
        ("File Explorer", 0.8, 201, 0.2, 159_800., 0.),
        ("Terminal.exe", 0.3, 35, 0.2, 0., 0.),
        ("Editor.exe", 1.1, 980, 0.3, 19_230., 0.),
        ("Windows Host Process", 0., 9, 0., 0., 0.),
        (
            "Content distribution and download manager",
            0.5,
            192,
            0.,
            80_620.,
            102_412.,
        ),
        ("Input Host", 0., 32, 0., 0., 0.),
        ("Settings.exe", 0., 25, 0., 0., 0.),
        ("Voice Chat", 2.1, 404, 0.6, 32768., 96_100.),
        ("Game Bar", 0.2, 182, 0., 0., 0.),
        ("Print Spooler", 0., 5, 0., 0., 0.),
        ("Runtime Broker", 0., 12, 0., 0., 0.),
        ("Lock App", 0., 27, 0., 0., 0.),
        ("Taskmgr.exe", 1.4, 192, 0.5, 1250., 100.),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(i, (name, cpu, mib, gpu, disk, network))| Process {
            name: name.into(),
            pid: 10_001 + 12 * i as u32,
            meta: processes::Metadata {
                path: match i {
                    0 | 20 => Some(r"System32\taskmgr.exe"),
                    1 => Some(r"System32\inetcpl.cpl"),
                    8 => Some("explorer.exe"),
                    9 => Some(r"System32\cmd.exe"),
                    10 => Some(r"System32\notepad.exe"),
                    14 => Some(r"System32\control.exe"),
                    _ => None,
                }
                .map(|file| {
                    Arc::new(PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(file))
                }),
                threads: 24,
                handles: 242,
                session: 1,
                priority: 8,
                parent: 2345,
            },
            usage: Usage {
                created: 1,
                cpu: Some(cpu),
                ram: (mib as u64) << 20,
                gpu: (i != 5).then_some(gpu),
                disk: (i != 5).then_some(disk),
                network: (i != 5).then_some(network),
                threads: 24,
                handles: 242,
                ..Default::default()
            },
        })
        .collect()
}

fn draw(win: &mut Window, cx: &mut App) {
    win.refresh();
    win.draw(cx).clear(cx);
}
fn input(win: &mut Window, cx: &mut App, from: (f32, f32), to: Option<(f32, f32)>) {
    let mut position = point(px(from.0.abs()), px(from.1));
    win.simulate_mouse_move(position, cx);
    draw(win, cx);
    let button = if from.0 < 0. {
        MouseButton::Right
    } else {
        MouseButton::Left
    };
    let modifiers = Modifiers::default();
    let _ = win.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    draw(win, cx);
    if let Some((x, y)) = to {
        for i in 1..=4 {
            position = point(
                px(from.0 + (x - from.0) * i as f32 / 4.),
                px(from.1 + (y - from.1) * i as f32 / 4.),
            );
            let _ = win.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: Some(button),
                    modifiers,
                }),
                cx,
            );
            draw(win, cx);
        }
    }
    if to.is_some() && (from.1 == 155. || from.1 == 384.) {
        let frame = win.render_to_image().unwrap();
        image::imageops::crop_imm(
            &frame,
            0,
            0,
            1210.min(frame.width()),
            804.min(frame.height()),
        )
        .to_image()
        .save(if from.0 > 500. {
            "target/ui/moving.png"
        } else {
            "target/ui/rail-moving.png"
        })
        .unwrap();
    }
    let _ = win.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }),
        cx,
    );
    draw(win, cx);
}

struct TestWindow {
    view: Entity<TaskE>,
    dimensions: Size<Pixels>,
}

impl Render for TestWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.dimensions.width)
            .h(self.dimensions.height)
            .child(self.view.clone())
    }
}

#[test]
#[ignore = "Requires a Windows desktop with Direct3D"]
fn render_and_interact() {
    let out = PathBuf::from("target/ui");
    std::fs::create_dir_all(&out).unwrap();
    let dir = out.join(format!("test-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let complete = RcFlag::default();
    let result = complete.clone();
    gpui_platform::application().with_assets(Icons).run(move |cx|{
        let state=data(&dir);
        let (_send,events)=async_channel::bounded(1);
        let (control,commands)=std::sync::mpsc::channel();
        let open=cx.open_window(WindowOptions{
            show:false,focus:false,
            titlebar:Some(TitlebarOptions{appears_transparent:true,..Default::default()}),
            window_bounds:Some(WindowBounds::Windowed(Bounds::centered(None,size(px(1210.),px(804.)),cx))),
            ..Default::default()
        },move |window,cx|{
            let view=cx.new(|cx|{
            let mut app=TaskE::new(dir,control,events,window,cx);
            app.power.state=Some(state.clone());
            app.dashboard.receive(state);
            app
            });
            cx.new(|_|TestWindow{view,dimensions:size(px(1210.),px(804.))})
        });
        cx.spawn(async move |cx|{
            let handle=open.await.unwrap();
            let view=handle.read_with(cx,|v,_|v.view.clone()).unwrap();
            let act=|cx:&mut AsyncApp,name:&str,click:Option<((f32,f32),Option<(f32,f32)>)>|{
                let dims=handle.read_with(cx,|v,_|v.dimensions).unwrap();
                cx.update_window(handle.into(),|_,win,cx|{
                    draw(win,cx);
                    if let Some((from,to))=click{input(win,cx,from,to);}
                    let frame=win.render_to_image().unwrap();
                    let scale=win.scale_factor();
                    image::imageops::crop_imm(&frame,0,0,
                        ((f32::from(dims.width)*scale) as u32).min(frame.width()),
                        ((f32::from(dims.height)*scale) as u32).min(frame.height())
                    ).to_image().save(out.join(format!("{name}.png"))).unwrap();
                }).unwrap();
            };
            view.update(cx,|v,cx|{
                v.updates.finish(Ok(Some(semver::Version::new(0, 7, 0))));
                cx.notify();
            });
            act(cx,"update-notice",None);
            act(cx,"update-dismissed",Some(((1165.,746.),None)));
            view.update(cx,|v,cx|assert!(v.page==Page::Monitor && v.updates.available() && v.update_notice(v.prefs.theme.colors(),cx).is_none()));
            view.update(cx,|v,cx|{
                v.updates.finish(Ok(Some(semver::Version::new(0, 7, 1))));
                v.prefs.theme=Theme::Light;
                cx.notify();
            });
            act(cx,"update-light",None);
            act(cx,"update-settings",Some(((1000.,745.),None)));
            assert!(view.read_with(cx,|v,_|v.page==Page::Settings && v.settings_section==settings::Section::Updates));
            act(cx,"update-manual",Some(((1134.,314.),None)));
            assert!(view.read_with(cx,|v,_|!v.prefs.auto_updates && !Preferences::read(&v.dir).auto_updates));
            view.update(cx,|v,cx|{v.updates.finish(Ok(None));cx.notify();});
            act(cx,"update-withdrawn",None);
            view.update(cx,|v,cx|{
                v.updates=Default::default();
                v.prefs.theme=Theme::Dark;
                v.settings_section=settings::Section::General;
                v.navigate(Page::Internet,cx);
            });
            act(cx,"internet",None);
            act(cx,"internet-adapters",Some(((1150.,80.),None)));
            assert!(view.read_with(cx,|v,_|v.editing_adapters));
            act(cx,"internet-hide",Some(((340.,80.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.hidden_adapters.len()==1));
            act(cx,"internet-show",Some(((340.,80.),None)));
            act(cx,"internet-done",Some(((1150.,80.),None)));
            view.update(cx,|v,cx|{v.editing=true;cx.notify();});
            act(cx,"internet-reorder",Some(((400.,120.),Some((760.,120.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.internet_order[1]==power_view::Widget::Received));
            act(cx,"internet-picker",Some(((-400.,120.),None)));
            assert!(view.read_with(cx,|v,_|v.tables.menu_open()));
            act(cx,"internet-hidden",Some(((463.,139.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.visible_count(Page::Internet)==4));
            view.update(cx,|v,cx|{v.editing=false;v.navigate(Page::Settings,cx);v.settings_section=settings::Section::Internet;cx.notify();});
            act(cx,"internet-settings",None);
            act(cx,"service-settings-open",Some(((264.,217.),None)));
            assert!(view.read_with(cx,|v,_|v.settings_section==settings::Section::Services));
            cx.background_executor().timer(Duration::from_millis(250)).await;
            act(cx,"service-settings",None);
            view.update(cx,|v,cx|{v.settings_section=settings::Section::General;v.navigate(Page::Monitor,cx);});
            act(cx,"power",Some(((95.,221.),None)));
            assert!(view.read_with(cx,|v,_|v.page==Page::Power));
            for (i,x) in [920.,960.,1000.,1040.,1074.,1108.,1145.].into_iter().enumerate(){
                act(cx,"power-range",Some(((x,297.),None)));
                assert!(view.read_with(cx,|v,_|v.power.range==i));
            }
            act(cx,"power-range",Some(((960.,297.),None)));
            assert!(view.read_with(cx,|v,_|v.power.range==1));
            act(cx,"power-energy",Some(((1140.,256.),None)));
            assert!(view.read_with(cx,|v,_|v.power.energy));
            act(cx,"power-component",Some(((500.,605.),None)));
            assert!(view.read_with(cx,|v,_|v.power.component.is_some()));
            act(cx,"power-deselect",Some(((500.,605.),None)));
            assert!(view.read_with(cx,|v,_|v.power.component.is_none()));
            act(cx,"power-select-second",Some(((500.,658.),None)));
            assert!(view.read_with(cx,|v,_|v.power.component.is_some()));
            act(cx,"power-show-all",Some(((1025.,255.),None)));
            assert!(view.read_with(cx,|v,_|v.power.component.is_none()));
            cx.update_window(handle.into(),|_,win,cx|{win.simulate_mouse_move(point(px(600.),px(400.)),cx);draw(win,cx);}).unwrap();
            assert!(view.read_with(cx,|v,_|v.power.hover.is_some()));
            cx.update_window(handle.into(),|_,win,cx|{win.simulate_mouse_move(point(px(600.),px(100.)),cx);draw(win,cx);}).unwrap();
            assert!(view.read_with(cx,|v,_|v.power.hover.is_none()));
            act(cx,"power-edit",Some(((85.,735.),None)));
            assert!(view.read_with(cx,|v,_|v.editing));
            act(cx,"power-reorder",Some(((400.,150.),Some((760.,150.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.power_order[2]==power_view::Widget::Current && Preferences::read(&v.dir).power_order==v.prefs.power_order));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"power-reorder-chart",Some(((600.,360.),Some((1130.,700.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.power_order.last()==Some(&power_view::Widget::Chart)));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"power-reorder-components",Some(((500.,300.),Some((1100.,300.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.power_order[5]==power_view::Widget::Components && Preferences::read(&v.dir).power_order==v.prefs.power_order));
            act(cx,"power-done",Some(((85.,735.),None)));
            act(cx,"monitor-return",Some(((95.,69.),None)));
            act(cx,"dashboard",None);
            cx.update_window(handle.into(),|_,win,cx|{win.simulate_mouse_move(point(px(650.),px(200.)),cx);draw(win,cx);}).unwrap();
            assert!(view.read_with(cx,|v,_|v.dashboard.hover.is_some()));
            cx.update_window(handle.into(),|_,win,cx|{win.simulate_mouse_move(point(px(600.),px(85.)),cx);draw(win,cx);}).unwrap();
            assert!(view.read_with(cx,|v,_|v.dashboard.hover.is_none()));
            act(cx,"locked-tabs",Some(((-80.,70.),None)));
            assert!(view.read_with(cx,|v,_|v.tab_menu.is_none()&&!v.editing));
            act(cx,"edit-tabs",Some(((85.,735.),None)));
            act(cx,"sidebar-reorder",Some(((82.,69.),Some((80.,145.)))));
            assert!(view.read_with(cx,|v,_|v.editing && v.prefs.tabs[2]==Page::Monitor));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"sidebar-picker",Some(((-85.,145.),None)));
            act(cx,"hide-current",Some(((160.,165.),None)));
            assert!(view.read_with(cx,|v,_|v.page==Page::Processes && !Preferences::read(&v.dir).tabs.contains(&Page::Monitor)));
            act(cx,"restore-tab",Some(((160.,165.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.tabs.last()==Some(&Page::Monitor) && v.prefs.tabs.len()==TABS.len()));
            act(cx,"reset-tabs",Some(((160.,353.),None)));
            act(cx,"lock-tabs",Some(((85.,735.),None)));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"monitor-restored",Some(((85.,69.),None)));
            assert!(view.read_with(cx,|v,_|!v.editing && v.prefs.tabs==TABS && v.page==Page::Monitor));
            act(cx,"locked-widgets",Some(((-400.,155.),None)));
            assert!(view.read_with(cx,|v,_|!v.tables.menu_open()));
            act(cx,"locked-widget-drag",Some(((1100.,155.),Some((510.,160.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.order[0]==Metric::Cpu));
            act(cx,"customize",Some(((85.,735.),None)));
            act(cx,"widget-picker",Some(((-400.,155.),None)));
            act(cx,"hide-widget",Some(((485.,174.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.hidden_widgets==[Metric::Cpu] && v.prefs.selected!=Metric::Cpu));
            act(cx,"restore-widget",Some(((485.,174.),None)));
            act(cx,"dismiss-widget-picker",Some(((522.,87.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.hidden_widgets.is_empty()));
            act(cx,"drag",Some(((1100.,155.),Some((510.,160.)))));
            let swapped=view.read_with(cx,|v,_|v.prefs.order[0]==Metric::Gpu(0));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"detail",Some(((552.,150.),None)));
            let detail=view.read_with(cx,|v,_|v.prefs.focused);
            act(cx,"cpu",Some(((320.,282.),None)));
            act(cx,"memory",Some(((320.,475.),None)));
            act(cx,"discrete",Some(((320.,380.),None)));
            let dgpu=view.read_with(cx,|v,_|v.prefs.selected==Metric::Gpu(1));
            act(cx,"rail-reorder",Some(((401.,384.),Some((399.,168.)))));
            let rail=view.read_with(cx,|v,_|v.prefs.order[..3]==[Metric::Gpu(1),Metric::Gpu(0),Metric::Cpu] && v.prefs.selected==Metric::Gpu(1));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"twelve-hours",Some(((1065.,85.),None)));
            let range=view.read_with(cx,|v,_|v.prefs.range==4);
            act(cx,"autostart",Some(((100.,184.),None)));
            cx.background_executor().timer(Duration::from_millis(250)).await;
            act(cx,"startup-loaded",None);
            cx.background_executor().timer(Duration::from_millis(650)).await;
            act(cx,"startup-sorted",None);
            let startup=view.read_with(cx,|v,_|v.page==Page::Autostart);
            act(cx,"startup-menu",Some(((-461.,180.),None)));
            let startup_menu=view.read_with(cx,|v,_|v.tables.menu_open());
            act(cx,"startup-dismiss",Some(((521.,89.),None)));
            act(cx,"startup-resize",Some(((778.,138.),Some((705.,138.)))));
            let dismissed=view.read_with(cx,|v,_|!v.tables.menu_open());
            act(cx,"services",Some(((95.,145.),None)));
            cx.background_executor().timer(Duration::from_millis(250)).await;
            act(cx,"services",None);
            let services=view.read_with(cx,|v,_|v.page==Page::Services);
            act(cx,"services-menu",Some(((-1080.,714.),None)));
            let services_menu=view.read_with(cx,|v,_|v.tables.menu_open());
            act(cx,"services-dismiss",Some(((494.,87.),None)));
            act(cx,"services-resize",Some(((959.,140.),Some((1040.,140.)))));
            let seed_processes=|cx:&mut AsyncApp|view.update(cx,|v,cx| {
                v.tables.set_totals(Some(Sample{cpu:38.,ram:57.,gpu:28.,disk:9.,rx:5_100_000.,tx:282_000.,..Default::default()}));
                v.tables.receive_processes(Ok(process_rows()));
                v.refresh_group_names(cx);
                cx.notify();
            });
            act(cx,"processes-loading",Some(((95.,106.),None)));
            seed_processes(cx);
            act(cx,"processes-seed",None);
            cx.background_executor().timer(Duration::from_millis(450)).await;
            act(cx,"processes",None);
            let friendly=view.read_with(cx,|v,_|v.tables.first_group_name().is_some_and(|s| !s.eq_ignore_ascii_case("taskmgr") && !s.ends_with(".exe")));
            let process_page=view.read_with(cx,|v,_|v.page==Page::Processes);
            let default_sort=view.read_with(cx,|v,_|v.tables.process_sort());
            let collapsed=view.read_with(cx,|v,_|v.tables.visible_process_rows());
            act(cx,"processes-expanded",Some(((234.,195.),None)));
            let expanded=view.read_with(cx,|v,_|v.tables.visible_process_rows() == collapsed+2);
            act(cx,"processes-details",Some(((-234.,195.),None)));
            let process_menu=view.read_with(cx,|v,_|v.tables.details_open());
            act(cx,"processes-next",Some(((866.,197.),None)));
            let next_member=view.read_with(cx,|v,_|v.tables.details_pid()==Some(10241));
            act(cx,"group-confirm",Some(((855.,614.),None)));
            let confirm=view.read_with(cx,|v,_|v.tables.group_action()==Some((true,true)));
            act(cx,"group-cancel",Some(((729.,614.),None)));
            let cancel=view.read_with(cx,|v,_|v.tables.group_action()==Some((true,false)));
            act(cx,"group-dismiss",Some(((62.,360.),None)));
            act(cx,"process-child",Some(((-317.,228.),None)));
            let child=view.read_with(cx,|v,_|v.tables.details_pid()==Some(10001) && v.tables.group_action()==Some((false,false)));
            act(cx,"processes-dismiss",Some(((62.,360.),None)));
            let process_dismissed=view.read_with(cx,|v,_|!v.tables.details_open());
            act(cx,"processes-collapsed",Some(((234.,195.),None)));
            let grouped=expanded && view.read_with(cx,|v,_|v.tables.visible_process_rows()==collapsed);
            act(cx,"processes-resize",Some(((499.,148.),Some((539.,148.)))));
            let resized=view.read_with(cx,|v,_|{
                let widths=&v.prefs.column_widths;
                eprintln!("column widths={widths:?}, next member={next_member}");
                widths[0].first().is_some_and(|&n|n>195.) && widths[1].get(3).is_some_and(|&n|n>275.) && widths[2].last().is_some_and(|&n|n>330.) && v.tables.process_sort()==default_sort && Preferences::read(&v.dir).column_widths==*widths
            });
            eprintln!("grouped={grouped} resized={resized}");
            act(cx,"lock-columns",Some(((85.,735.),None)));
            act(cx,"locked-picker",Some(((-300.,148.),None)));
            assert!(view.read_with(cx,|v,_|!v.editing&&!v.tables.menu_open()));
            act(cx,"processes-name",Some(((300.,148.),None)));
            let name_sort=view.read_with(cx,|v,_|v.tables.process_sort());
            act(cx,"processes-name-reverse",Some(((300.,148.),None)));
            let name_reverse=view.read_with(cx,|v,_|v.tables.process_sort());
            act(cx,"processes-network",Some(((1132.,148.),None)));
            let network_sort=view.read_with(cx,|v,_|v.tables.process_sort());
            act(cx,"processes-network-reverse",Some(((1132.,148.),None)));
            seed_processes(cx);
            let network_reverse=view.read_with(cx,|v,_|v.tables.process_sort());
            let sorts=[default_sort,name_sort,name_reverse,network_sort,network_reverse];
            let process_sorts=sorts==[("CPU","down"),("Name","down"),("Name","up"),("Network","down"),("Network","up")];
            act(cx,"locked-column-drag",Some(((300.,148.),Some((1100.,148.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.process_columns.is_empty()));
            act(cx,"unlock-columns",Some(((85.,735.),None)));
            act(cx,"column-picker",Some(((-300.,148.),None)));
            assert!(view.read_with(cx,|v,_|v.tables.menu_open()));
            act(cx,"gpu-memory",Some(((380.,357.),None)));
            assert!(view.read_with(cx,|v,_|v.prefs.process_columns.last().is_some_and(|s|s=="GPU memory")));
            act(cx,"dismiss-columns",Some(((600.,90.),None)));
            act(cx,"move-column",Some(((300.,148.),Some((1100.,148.)))));
            assert!(view.read_with(cx,|v,_|v.prefs.process_columns.first().is_some_and(|s|s=="PID") && Preferences::read(&v.dir).process_columns==v.prefs.process_columns));
            for (tab,y) in [("services",145.),("autostart",184.)]{
                act(cx,tab,Some(((95.,y),None)));
                act(cx,&format!("{tab}-picker"),Some(((-300.,138.),None)));
                act(cx,&format!("{tab}-hidden"),Some(((380.,185.),None)));
                assert!(view.read_with(cx,|v,_|v.tables.menu_open() && (if v.page==Page::Services{v.prefs.service_columns.len()==4}else{v.prefs.startup_columns.len()==3})));
                act(cx,"dismiss-picker",Some(((521.,89.),None)));
                act(cx,&format!("{tab}-moved"),Some(((300.,138.),Some((1100.,138.)))));
                assert!(view.read_with(cx,|v,_|{
                    let prefs=Preferences::read(&v.dir);
                    let cols=if v.page==Page::Services{prefs.service_columns}else{prefs.startup_columns};
                    cols.last().is_some_and(|s|s=="Name") && prefs.process_columns==v.prefs.process_columns
                }));
            }
            act(cx,"done-customizing",Some(((85.,735.),None)));
            act(cx,"settings",Some(((90.,773.),None)));
            let settings=view.read_with(cx,|v,_|v.page==Page::Settings);
            act(cx,"power-settings",Some(((266.,145.),None)));
            assert!(view.read_with(cx,|v,_|v.settings_section==settings::Section::Power));
            act(cx,"power-tariff",Some(((1100.,229.),None)));
            cx.update_window(handle.into(),|_,win,cx|{
                for key in ["1", ".", "7", "5", "enter"] {
                    let _=win.dispatch_event(PlatformInput::KeyDown(KeyDownEvent{keystroke:Keystroke::parse(key).unwrap(),is_held:false,prefer_character_input:true}),cx);
                    draw(win,cx);
                }
            }).unwrap();
            assert!(view.read_with(cx,|v,_|v.prefs.power.price==1.75 && Preferences::read(&v.dir).power.price==1.75));
            act(cx,"power-tariff-saved",None);
            act(cx,"general-return",Some(((269.,70.),None)));
            act(cx,"exe-names",Some(((1117.,318.),None)));
            let exe=view.read_with(cx,|v,_|v.prefs.exe_names && v.tables.first_group_name()==Some("Taskmgr.exe") && Preferences::read(&v.dir).exe_names);
            act(cx,"app-names",Some(((1018.,318.),None)));
            let names=exe && view.read_with(cx,|v,_|!v.prefs.exe_names && v.tables.first_group_name()!=Some("Taskmgr.exe"));
            eprintln!("friendly={friendly} confirm={confirm} cancel={cancel} individual={child} exe={exe} names={names}");
            act(cx,"integration",Some(((266.,108.),None)));
            let integration=view.read_with(cx,|v,_|v.settings_section==settings::Section::Integration);
            act(cx,"general",Some(((269.,70.),None)));
            act(cx,"speed",Some(((994.,422.),None)));
            act(cx,"history",Some(((1121.,633.),None)));
            act(cx,"both-off",Some(((1126.,706.),None)));
            act(cx,"memory-off",Some(((1126.,634.),None)));
            let updates=commands.try_iter().filter_map(|command|match command {
                monitor::Request::Config(step,retention)=>Some((step,retention)),
                _=>None,
            }).collect::<Vec<_>>();
            let intervals=updates==[(true,true),(false,true),(false,false),(true,false)].map(|(usage,memory)|(1,history::Retention{usage,memory}));
            act(cx,"reset",Some(((1126.,487.),None)));
            act(cx,"top",Some(((1117.,245.),None)));
            act(cx,"edit-top",Some(((150.,23.),None)));
            act(cx,"move-top",Some(((230.,23.),Some((415.,23.)))));
            assert!(view.read_with(cx,|v,_|v.editing && v.prefs.tabs[1]==Page::Monitor));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"top-picker",Some(((-225.,23.),None)));
            act(cx,"top-reset",Some(((294.,232.),None)));
            act(cx,"top-done",Some(((150.,23.),None)));
            assert!(view.read_with(cx,|v,_|!v.editing && v.prefs.tabs==TABS));
            cx.background_executor().timer(Duration::from_millis(270)).await;
            act(cx,"top-dark",Some(((226.,23.),None)));
            act(cx,"top-settings",Some(((117.,23.),None)));
            let cog=view.read_with(cx,|v,_|v.page==Page::Settings && v.prefs.top);
            act(cx,"theme",Some(((980.,184.),None)));
            act(cx,"light-12h",Some(((226.,23.),None)));
            act(cx,"light",Some(((905.,85.),None)));
            let light=view.read_with(cx,|v,_|v.prefs.theme==Theme::Light && v.page==Page::Monitor && v.prefs.range==0);
            act(cx,"processes-top",Some(((400.,23.),None)));
            seed_processes(cx);
            act(cx,"processes-light",None);
            let process_top=view.read_with(cx,|v,_|v.page==Page::Processes);
            act(cx,"back-to-monitor",Some(((226.,23.),None)));
            handle.update(cx,|v,_,cx| {v.dimensions=size(px(880.),px(620.));cx.notify();}).unwrap();
            view.update(cx,|v,cx|{v.prefs=Preferences::default();cx.notify();});
            act(cx,"small",None);
            act(cx,"small-gpu",Some(((301.,370.),None)));
            act(cx,"small-settings",Some(((85.,590.),None)));
            act(cx,"small-processes-tab",Some(((95.,106.),None)));
            seed_processes(cx);
            act(cx,"small-processes",None);
            let process_small=view.read_with(cx,|v,_|v.page==Page::Processes && !v.prefs.top);
            let processes=friendly && confirm && cancel && child && names && grouped && resized && next_member && process_page && process_menu && process_dismissed && process_sorts && process_top && process_small;
            eprintln!("processes={process_page}, menu={process_menu}, dismissed={process_dismissed}, sorts={sorts:?}, top={process_top}, small={process_small}");
            eprintln!("swap={swapped}, detail={detail}, startup={startup}, services={services}, settings={settings}, integration={integration}");
            eprintln!("12h={range}, cog={cog}, light={light}");
            eprintln!("menus {startup_menu} {services_menu} dismissed {dismissed}, updates {updates:?}, GPU detail {dgpu}, rail {rail}");
            result.set(processes && intervals && dgpu && rail && startup_menu && services_menu && dismissed && swapped && detail && startup && services && settings && integration && range && cog && light);
            cx.update(|cx|cx.quit());
        }).detach();
    });
    assert!(complete.get(), "Check the renders under target/ui");
}
type RcFlag = std::rc::Rc<std::cell::Cell<bool>>;

#[test]
fn copy_preserves_the_full_command() {
    // Use GPUI's in-memory clipboard. No launch, disk reads from the user's
    // preferences, or writes to the actual desktop clipboard are involved.
    let mut cx = TestAppContext::single();
    let dir = std::env::temp_dir().join(format!("taske-copy-{}", std::process::id()));
    let (_send, events) = async_channel::bounded(1);
    let (control, _commands) = std::sync::mpsc::channel();
    let window = cx.add_window(|win, cx| TaskE::new(dir, control, events, win, cx));
    let view = window.root(&mut cx).unwrap();
    let full = format!(
        r#""C:\My Apps\Łódź\Startup.exe" --flag "{}" --minimized"#,
        "long argument ".repeat(20)
    );
    view.update(&mut cx, |app, cx| app.copy_command(full.clone().into(), cx));
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(full)
    );
    cx.quit();
}
