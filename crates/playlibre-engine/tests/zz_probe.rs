#[test]
fn probe() {
    let mut s = playlibre_engine::session::start_on(playlibre_instance::InstanceTree::new(), true).unwrap();
    let r = s.runtime().run("p", r#"
    local h = Instance.new("Humanoid")
    print(h.DisplayDistanceType, h.HealthDisplayType, h.NameOcclusion, h.DisplayName, h.NameDisplayDistance)
    for _, e in {Enum.HumanoidDisplayDistanceType, Enum.HumanoidHealthDisplayType, Enum.NameOcclusion, Enum.DevComputerMovementMode, Enum.DevTouchMovementMode, Enum.CameraMode} do
      local t = {} for _, i in e:GetEnumItems() do table.insert(t, tostring(i).."="..i.Value) end print(table.concat(t, " "))
    end
    local sp = game:GetService("StarterPlayer")
    print(sp.DevComputerMovementMode, sp.CameraMode, sp.NameDisplayDistance, sp.HealthDisplayDistance)
    local p = game:GetService("Players"):GetPlayers()[1]
    print(p.DevComputerMovementMode, p.NameDisplayDistance, p.Character.Humanoid.DisplayName, p.DisplayName)
    "#); println!("{r:?}");
    for _ in 0..3 { s.step(1.0/60.0, Default::default()); }
    for l in s.take_log() { println!("{}", l.text); }
}
