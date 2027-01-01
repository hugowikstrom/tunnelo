//! Det som är lika på alla datorer som visar sin skärm: vad som skickas, när,
//! och i vilken form. Plattformen lämnar bilder (`strom::Kalla`) och utför det
//! användaren gör (`session::Dator`).

pub mod bildlage;
pub mod farg;
pub mod flode;
pub mod rutor;
pub mod session;
pub mod snabb;
pub mod statistik;
pub mod strom;
pub mod tecken;

pub type Fel = Box<dyn std::error::Error + Send + Sync>;
