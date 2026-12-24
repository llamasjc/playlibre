//! What `Instance.new` gives an instance to start with, where the public API
//! docs' values differ from the ones the editor's inserts and older places
//! start from (a new label there has text big enough to read, a new hinge
//! motor is strong enough to turn).

use playlibre_instance::{
    ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, UDim2, Vec2, Vec3,
};

/// What a new `class` is called, when that isn't the class's own name.
pub(crate) fn name(class: &str) -> Option<&'static str> {
    Some(match class {
        "BoolValue" | "BrickColorValue" | "CFrameValue" | "Color3Value" | "IntValue" | "NumberValue"
        | "ObjectValue" | "RayValue" | "StringValue" | "Vector3Value" => "Value",
        "BindableEvent" => "Event",
        "BindableFunction" => "Function",
        "SpecialMesh" | "BlockMesh" | "CylinderMesh" => "Mesh",
        "WedgePart" => "Wedge",
        "CornerWedgePart" => "CornerWedge",
        "TrussPart" => "Truss",
        "BloomEffect" => "Bloom",
        "BlurEffect" => "Blur",
        "ColorCorrectionEffect" => "ColorCorrection",
        "DepthOfFieldEffect" => "DepthOfField",
        "SunRaysEffect" => "SunRays",
        _ => return None,
    })
}

/// Sets what a new `class` starts with.
pub(crate) fn apply(tree: &mut InstanceTree, id: InstanceId, class: ClassKind) {
    use ClassKind as C;
    use Property as P;
    use PropertyValue::{Color3 as Colour, Number, String as Text, UDim2 as Size};
    let colour = |r, g, b| Colour(Color3::new(r, g, b));
    let mut set = |property, value| {
        // Every pair here is one of the class's own: see the test below.
        let done = tree.set(id, property, value);
        debug_assert!(done.is_ok(), "{class:?}: {done:?}");
    };
    match class {
        C::TextLabel | C::TextButton => set(P::TextSize, Number(8.0)),
        C::TextBox => {
            set(P::TextSize, Number(8.0));
            set(P::PlaceholderText, Text(String::new()));
            set(P::Text, Text("TextBox".to_owned()));
        }
        C::BillboardGui => {
            set(P::MaxDistance, Number(f64::INFINITY));
            set(P::GuiSize, Size(UDim2::new(0.0, 0.0, 0.0, 0.0)));
            set(P::StudsOffset, PropertyValue::Vec3(Vec3::ZERO));
        }
        C::BloomEffect => {
            set(P::BloomIntensity, Number(0.4));
            set(P::Threshold, Number(0.95));
        }
        C::Atmosphere => {
            set(P::Color, colour(0.7843, 0.6667, 0.4235));
            let _ = tree.set_extra(id, "Decay", Some(colour(0.3608, 0.2353, 0.0549)));
        }
        C::HingeConstraint => {
            for property in [P::AngularSpeed, P::MotorMaxTorque, P::ServoMaxTorque] {
                set(property, Number(0.0));
            }
        }
        C::AngularVelocity => set(P::MaxTorque, Number(0.0)),
        C::AlignPosition => set(P::MaxVelocity, Number(f64::INFINITY)),
        C::Motor6D => set(P::MaxVelocity, Number(0.0)),
        C::UISizeConstraint => {
            set(P::MaxSize, PropertyValue::Vec2(Vec2::new(f32::INFINITY, f32::INFINITY)));
        }
        C::AlignOrientation => set(P::MaxTorque, Number(10_000.0)),
        C::VectorForce => set(P::Force, PropertyValue::Vec3(Vec3::new(1000.0, 0.0, 0.0))),
        C::SpringConstraint => {
            set(P::Damping, Number(0.0));
            set(P::Stiffness, Number(0.0));
        }
        C::Beam | C::Trail => set(P::Transparency, Number(0.5)),
        _ => {}
    }
}
