use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::net::{hear_calls, wait_for_call};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};
use playlibre_script::UserInput;

const DT: f32 = 1.0 / 60.0;

fn place() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let remote = tree.create(ClassKind::RemoteEvent, "Place").unwrap();
    tree.set_parent(remote, tree.service(ClassKind::ReplicatedStorage)).unwrap();
    let server = tree.create(ClassKind::Script, "Server").unwrap();
    let source = "game.ReplicatedStorage.Place.OnServerEvent:Connect(function() workspace:SetAttribute('Placed', true) end)";
    tree.set(server, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(server, tree.service(ClassKind::ServerScriptService)).unwrap();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts);
    let local = tree.create(ClassKind::LocalScript, "Local").unwrap();
    let source = r#"
        game:GetService("UserInputService").InputBegan:Connect(function(input)
            if input.UserInputType == Enum.UserInputType.MouseButton1 then
                game.ReplicatedStorage:WaitForChild("Place"):FireServer()
            end
        end)
        workspace:SetAttribute("Listening", true)
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(local, starter).unwrap();
    tree
}

fn has(session: &PlaySession, name: &str) -> bool {
    let t = session.runtime().tree().borrow();
    matches!(t.get_attribute(t.workspace(), name), Ok(Some(PropertyValue::Bool(true))))
}

fn waited(most: Duration) -> bool {
    let now = Instant::now();
    wait_for_call(now, now + most)
}

#[test]
fn a_click_is_sent_and_answered_at_once() {
    let mut host = PlaySession::host(Rc::new(RefCell::new(place())), 0, None, false).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    for _ in 0..900 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if has(&guest, "Listening") {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(has(&guest, "Listening"));

    hear_calls();
    guest.step(DT, CharacterInput::default());
    assert!(!waited(Duration::from_millis(5)));
    guest.input_began(UserInput::MouseButton1, false);
    guest.step(DT, CharacterInput::default());
    assert!(waited(Duration::from_secs(5)));

    // Far sooner than the next changes would go out.
    host.answer_now();
    host.step(0.001, CharacterInput::default());
    assert!(has(&host, "Placed"));
    guest.step(DT, CharacterInput::default());
    assert!(has(&guest, "Placed"));
}
