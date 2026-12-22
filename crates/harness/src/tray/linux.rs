//! StatusNotifierItem and DBusMenu share the user's session bus. One
//! sleeping worker services the panel even while the GPU window is gone.
//! No XEmbed helpers, toolkit event loops or desktop commands are needed.
use super::{Event, SIDE, pixels};
use crate::controls::{Command, Item, Menu};
use anyhow::{Result, ensure};
use dbus::{
    Message, MessageType, Path,
    arg::{PropMap, RefArg, Variant},
    blocking::{Connection, stdintf::org_freedesktop_dbus::RequestNameReply},
    channel::{BusType, Channel, default_reply},
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fd::BorrowedFd,
};
use std::{
    env,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener, UnixStream},
    },
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use winit::event_loop::EventLoopProxy;

mod shortcut;

const SNI: &str = "org.kde.StatusNotifierItem";
const ITEM: &str = "/StatusNotifierItem";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const MENU: &str = "com.canonical.dbusmenu";
const PATH: &str = "/MenuBar";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub struct Tray {
    proxy: EventLoopProxy<Event>,
    listener: Option<shortcut::Listener>,
    latest: Arc<Mutex<Option<Menu>>>,
    wake: Option<UnixStream>,
}

impl Tray {
    pub fn start(proxy: EventLoopProxy<Event>) -> Result<Option<Self>> {
        // A bare X11 session can recall a parked draft without a panel or
        // even a session bus. Never let libdbus launch a helper program.
        let mut hash = DefaultHasher::new();
        if crate::wayland() {
            env::var_os("XDG_RUNTIME_DIR").hash(&mut hash);
            env::var_os("WAYLAND_DISPLAY").hash(&mut hash);
        } else {
            cyberhand_computer_use::ipc::x11_display().hash(&mut hash);
        }
        let service = format!("org.cyberhand.Harness.x{:x}", hash.finish());
        let address = env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
        let Some(mut channel) = address
            .split(';')
            .all(|s| s.starts_with("unix:"))
            .then(|| Channel::get_private(BusType::Session).ok())
            .flatten()
        else {
            return Self::without_bus(&service, proxy);
        };
        channel.set_watch_enabled(true);
        let conn = Connection::from(channel);
        if conn.request_name(service.as_str(), false, false, true)?
            != RequestNameReply::PrimaryOwner
        {
            let target = conn.with_proxy(service, ITEM, Duration::from_secs(3));
            target.method_call::<(), _, _, _>(SNI, "Activate", (0i32, 0i32))?;
            return Ok(None);
        }
        conn.add_match_no_cb(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{WATCHER}'"))?;
        let (wake, read) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let latest = Arc::new(Mutex::new(None));
        let inbox = Arc::clone(&latest);
        let events = proxy.clone();
        thread::Builder::new().name("panel".into()).spawn(move || {
            if let Err(e) = serve(conn, read, inbox, &proxy) {
                eprintln!("Desktop panel disconnected: {e}");
                let _ = proxy.send_event(Event::RecallLost);
            }
        })?;
        // Activation is available whether or not a panel owns the watcher.
        Ok(Some(Self {
            proxy: events,
            listener: None,
            latest,
            wake: Some(wake),
        }))
    }

    // A Linux abstract socket is automatically released at process exit.
    // Both ends check kernel-supplied credentials. Connecting can only show
    // the window, it never transports a path, a command or a draft.
    fn without_bus(name: &str, proxy: EventLoopProxy<Event>) -> Result<Option<Self>> {
        use rustix::{net::sockopt::socket_peercred, process::geteuid};
        let uid = geteuid();
        let address =
            SocketAddr::from_abstract_name(format!("{name}.{}", uid.as_raw()).as_bytes())?;
        let listener = match UnixListener::bind_addr(&address) {
            Ok(socket) => socket,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                let socket = UnixStream::connect_addr(&address)?;
                ensure!(
                    socket_peercred(&socket)?.uid == uid,
                    "different desktop owner"
                );
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let events = proxy.clone();
        thread::Builder::new()
            .name("recall".into())
            .spawn(move || {
                for client in listener.incoming() {
                    let Ok(client) = client else { break };
                    if socket_peercred(&client).is_ok_and(|peer| peer.uid == uid)
                        && proxy.send_event(Event::Invoke(Command::Show)).is_err()
                    {
                        return;
                    }
                }
                let _ = proxy.send_event(Event::RecallLost);
            })?;
        Ok(Some(Self {
            proxy: events,
            listener: None,
            latest: Arc::default(),
            wake: None,
        }))
    }

    pub fn bind(&mut self, keys: &[crate::wake::Chord]) -> Result<()> {
        // A layout may temporarily have no key matching any gesture.
        // Release all grabs but keep the passive layout subscription so
        // returning to the original layout can restore the shortcuts.
        if self.listener.is_none() && !keys.is_empty() {
            self.listener = Some(shortcut::Listener::new(self.proxy.clone())?);
        }
        if let Some(listener) = &mut self.listener {
            listener.bind(keys)?;
        }
        Ok(())
    }

    pub fn update(&mut self, menu: &Menu) {
        let Some(wake) = &mut self.wake else {
            return;
        };
        // At most one pending menu. A slow panel cannot accumulate a
        // queue of old model catalogs or block the input event loop.
        *self.latest.lock().unwrap() = Some(menu.clone());
        let _ = wake.write(&[1]);
    }
}

fn serve(
    conn: Connection,
    mut read: UnixStream,
    latest: Arc<Mutex<Option<Menu>>>,
    proxy: &EventLoopProxy<Event>,
) -> Result<()> {
    let bus = conn.channel();
    let mut current = None;
    let mut revision = 0;
    let mut next_id = 1;
    let register = || {
        let mut msg = Message::new_method_call(
            WATCHER,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
        )
        .unwrap()
        .append1(ITEM);
        msg.set_auto_start(false);
        let _ = bus.send(msg);
    };
    loop {
        while let Some(m) = bus.pop_message() {
            if m.msg_type() == MessageType::Signal
                && m.sender().as_deref() == Some("org.freedesktop.DBus")
                && m.member().as_deref() == Some("NameOwnerChanged")
                && let Ok((WATCHER, _, new)) = m.read3::<&str, &str, &str>()
            {
                if !new.is_empty() && current.is_some() {
                    register();
                }
            } else if m.msg_type() == MessageType::MethodCall {
                let result = reply(&m, current.as_ref(), proxy).or_else(|| default_reply(&m));
                if let Some(r) = result
                    && !m.get_no_reply()
                {
                    let _ = bus.send(r);
                }
            }
        }
        // SAFETY: The channel owns this descriptor throughout poll. Refresh
        // the interest mask after each read or write, including backpressure.
        let watch = bus.watch();
        let fd = unsafe { BorrowedFd::borrow_raw(watch.fd) };
        let mut flags = PollFlags::IN;
        if watch.write {
            flags |= PollFlags::OUT;
        }
        let mut fds = [PollFd::new(&read, PollFlags::IN), PollFd::new(&fd, flags)];
        match poll(&mut fds, None) {
            Err(rustix::io::Errno::INTR) => continue,
            other => {
                other?;
            }
        }
        if !fds[0].revents().is_empty() {
            if read.read(&mut [0; 256])? == 0 {
                return Ok(());
            }
            let menu = latest.lock().unwrap().take();
            if let Some(menu) = menu {
                revision += 1;
                current = Some(Layout::new(menu, revision, &mut next_id));
                if revision == 1 {
                    register();
                } else {
                    for signal in ["NewIcon", "NewToolTip", "NewTitle"] {
                        let _ = bus.send(Message::new_signal(ITEM, SNI, signal).unwrap());
                    }
                    let _ = bus.send(
                        Message::new_signal(PATH, MENU, "LayoutUpdated")
                            .unwrap()
                            .append2(revision, 0i32),
                    );
                }
            }
        }
        ensure!(
            bus.read_write(Some(Duration::ZERO)).is_ok(),
            "session bus closed"
        );
    }
}

type Value = Variant<Box<dyn RefArg>>;
type Node = (i32, PropMap, Vec<Value>);
fn value(v: impl RefArg + 'static) -> Value {
    Variant(Box::new(v))
}

struct Layout {
    title: String,
    revision: u32,
    icon: Vec<u8>,
    entries: Vec<(i32, i32, Item)>,
}

impl Layout {
    fn new(menu: Menu, revision: u32, next: &mut i32) -> Self {
        // Never reuse an id for a different action. A click from a stale
        // desktop panel must not activate a newly inserted menu item.
        let icon = pixels(menu.task, menu.waiting)
            .into_iter()
            .flat_map(|[r, g, b, a]| [a, r, g, b])
            .collect();
        let mut entries = vec![(0, -1, Item::default())];
        for mut parent in menu.items {
            let id = *next;
            *next += 1;
            for child in std::mem::take(&mut parent.children) {
                entries.push((*next, id, child));
                *next += 1;
            }
            entries.push((id, 0, parent));
        }
        Self {
            title: menu.title,
            revision,
            icon,
            entries,
        }
    }

    fn properties(&self, path: &str) -> PropMap {
        let mut p = PropMap::new();
        if path == ITEM {
            let empty = Vec::<(i32, i32, Vec<u8>)>::new();
            p.insert("Id".into(), value("cyberhand".to_string()));
            p.insert("Category".into(), value("ApplicationStatus".to_string()));
            p.insert("Status".into(), value("Active".to_string()));
            p.insert("Title".into(), value(self.title.clone()));
            p.insert("WindowId".into(), value(0u32));
            p.insert("IconName".into(), value("".to_string()));
            p.insert(
                "IconPixmap".into(),
                value(vec![(SIDE as i32, SIDE as i32, self.icon.clone())]),
            );
            p.insert(
                "ToolTip".into(),
                value((
                    String::new(),
                    empty,
                    "CyberHand".to_string(),
                    self.title.clone(),
                )),
            );
            p.insert("Menu".into(), value(Path::from(PATH)));
            p.insert("ItemIsMenu".into(), value(false));
        } else {
            p.insert("Version".into(), value(4u32));
            p.insert("Status".into(), value("normal".to_string()));
            p.insert("TextDirection".into(), value("ltr".to_string()));
            p.insert("IconThemePath".into(), value(Vec::<String>::new()));
        }
        p
    }

    fn node(&self, id: i32, depth: i32) -> Option<Node> {
        let (_, _, item) = self.entries.iter().find(|(key, _, _)| *key == id)?;
        let mut props = PropMap::new();
        let mut children = vec![];
        if id != 0 {
            props.insert("label".into(), value(item.label.replace('_', "__")));
        }
        if let Some(selected) = item.checked {
            props.insert("toggle-type".into(), value("radio".to_string()));
            props.insert("toggle-state".into(), value(i32::from(selected)));
        }
        if item.command.is_none() {
            if self.entries.iter().any(|(_, parent, _)| *parent == id) {
                props.insert("children-display".into(), value("submenu".to_string()));
                if depth != 0 {
                    for (key, parent, _) in &self.entries {
                        if *parent == id {
                            children.push(value(self.node(*key, depth.saturating_sub(1))?));
                        }
                    }
                }
            } else {
                props.insert("enabled".into(), value(false));
            }
        }
        Some((id, props, children))
    }
}

fn reply(m: &Message, current: Option<&Layout>, proxy: &EventLoopProxy<Event>) -> Option<Message> {
    let path = m.path()?;
    let iface = m.interface()?;
    let method = m.member()?;
    let invoke = |cmd| {
        let _ = proxy.send_event(Event::Invoke(cmd));
    };
    if &*path == ITEM && &*iface == SNI {
        match &*method {
            "Activate" | "SecondaryActivate" => invoke(Command::Show),
            "ContextMenu" => {
                // Some panels request a client-rendered menu instead of
                // consuming the DBusMenu tree themselves.
                let (x, y) = m.read2::<i32, i32>().ok()?;
                let _ = proxy.send_event(Event::Popup(x, y));
            }
            _ => return None,
        }
        return Some(m.method_return());
    }
    let data = current?;
    if &*iface == PROPERTIES && matches!(&*path, ITEM | PATH) {
        let mut props = data.properties(&path);
        return match &*method {
            "GetAll" => Some(m.method_return().append1(props)),
            "Get" => Some(
                m.method_return()
                    .append1(props.remove(m.read2::<&str, &str>().ok()?.1)?),
            ),
            _ => None,
        };
    }
    if &*path != PATH || &*iface != MENU {
        return None;
    }
    let click = |id: i32, event: &str| {
        let Some((_, _, item)) = data.entries.iter().find(|(key, _, _)| *key == id) else {
            return false;
        };
        if event == "clicked"
            && let Some(cmd) = &item.command
        {
            invoke(cmd.clone());
        }
        true
    };
    Some(match &*method {
        "GetLayout" => {
            let (id, depth) = m.read2::<i32, i32>().ok()?;
            m.method_return()
                .append2(data.revision, data.node(id, depth)?)
        }
        "AboutToShow" => m.method_return().append1(false),
        "AboutToShowGroup" => m
            .method_return()
            .append2(Vec::<i32>::new(), Vec::<i32>::new()),
        "GetGroupProperties" => {
            let ids = m.read1::<Vec<i32>>().ok()?;
            let items: Vec<_> = data
                .entries
                .iter()
                .filter(|(id, _, _)| ids.is_empty() || ids.contains(id))
                .filter_map(|(id, _, _)| Some((*id, data.node(*id, 0)?.1)))
                .collect();
            m.method_return().append1(items)
        }
        "GetProperty" => {
            let (id, name) = m.read2::<i32, &str>().ok()?;
            m.method_return().append1(data.node(id, 0)?.1.remove(name)?)
        }
        "Event" => {
            let (id, event) = m.read2::<i32, &str>().ok()?;
            click(id, event);
            m.method_return()
        }
        "EventGroup" => {
            let events = m
                .read1::<Vec<(i32, &str, Variant<dbus::arg::Iter<'_>>, u32)>>()
                .ok()?;
            let errors: Vec<_> = events
                .into_iter()
                .filter_map(|(id, name, _, _)| (!click(id, name)).then_some(id))
                .collect();
            m.method_return().append1(errors)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{controls::Controls, input::Task};
    #[test]
    fn menu_ids_do_not_retarget_stale_clicks() {
        let c = Controls::default();
        let mut next = 1;
        let old = Layout::new(c.menu(Task::Running, true), 1, &mut next);
        let new = Layout::new(c.menu(Task::Stopped, false), 2, &mut next);
        let (_, _, children) = old.node(0, -1).unwrap();
        assert!(!children.is_empty());
        assert_eq!(children[0].0.signature().to_string(), "(ia{sv}av)");
        assert!(
            old.entries
                .iter()
                .skip(1)
                .all(|(id, _, _)| new.node(*id, -1).is_none())
        );
        assert_eq!(
            new.properties(ITEM)["IconPixmap"].0.signature().to_string(),
            "a(iiay)"
        );
    }
}
