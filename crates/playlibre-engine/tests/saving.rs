use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::PlaySession;
use playlibre_engine::character::CharacterInput;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const SRC: &str = r#"
local Players = game:GetService("Players")
local DSS = game:GetService("DataStoreService")
local a = DSS:GetDataStore("A")
local b = DSS:GetDataStore("B")
local c = DSS:GetDataStore("C")
local d = DSS:GetDataStore("D")
Players.PlayerAdded:Connect(function(p)
  local ls = Instance.new("Folder"); ls.Name = "leaderstats"; ls.Parent = p
  local v = Instance.new("IntValue"); v.Name = "Coins"; v.Parent = ls
  local got = a:GetAsync(p.UserId)
  v.Value = (got or 0) + 1
end)
Players.PlayerRemoving:Connect(function(p)
  a:SetAsync(p.UserId, p.leaderstats.Coins.Value)
end)
Players.PlayerRemoving:Connect(function(p)
  local coins = p.leaderstats.Coins.Value
  task.wait(0.5)
  b:SetAsync("p" .. p.UserId, coins)
end)
Players.PlayerRemoving:Connect(function(p)
  task.wait()
  d:SetAsync("p" .. p.UserId, p.leaderstats.Coins.Value)
end)
game:BindToClose(function()
  for _, p in Players:GetPlayers() do
    c:SetAsync("p" .. p.UserId, p.leaderstats.Coins.Value)
  end
end)
"#;

fn tree() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::Script, "Game").unwrap();
    let service = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(script, Some(service)).unwrap();
    tree.set(script, Property::Source, PropertyValue::String(SRC.into())).unwrap();
    tree
}

fn round(saved: Option<&str>, guest_first: bool) -> String {
    let mut host = PlaySession::host_here_only(Rc::new(RefCell::new(tree())), saved).unwrap();
    let addr = host.host_address().unwrap().to_string();
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &addr, "Bea").unwrap();
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(3) {
        host.step(1.0 / 60.0, CharacterInput::default());
        guest.step(1.0 / 60.0, CharacterInput::default());
        std::thread::sleep(Duration::from_millis(5));
    }
    if guest_first {
        guest.stop();
        drop(guest);
        for _ in 0..3 {
            host.step(1.0 / 60.0, CharacterInput::default());
        }
    }
    host.stop();
    host.save_data()
}

#[test]
fn saves_after_a_wait_or_from_left_players_land() {
    let first = round(None, true);
    let second = round(Some(&first), false);
    let data: playlibre_instance::serde_json::Value =
        playlibre_instance::serde_json::from_str(&second).unwrap();
    assert_eq!(data["A"]["1"], 2, "{second}");
    for store in ["B", "C", "D"] {
        assert_eq!(data[store]["p1"], 2, "{second}");
    }
}
