//! Fönstret: datorns id och kod, frågor om att släppa in någon, och vem som är
//! ansluten just nu.

use crate::autostart;
use crate::konfig::Konfig;
use crate::natet::sattets_namn;
use crate::skarm::Skarm;
use crate::sparr::{Kod, KOD_GALLER};
use crate::sprak::t;
use crate::tillstand::{Nat, Tillstand};
use eframe::egui::{self, Color32, RichText};
use sakerhet::losen::{self, Svagt};
use sakerhet::Satt;
use std::time::{Duration, Instant};

const BLA: Color32 = Color32::from_rgb(0x3f, 0xb6, 0xff);
const ROD: Color32 = Color32::from_rgb(0xda, 0x36, 0x33);
const GRON: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);

pub fn kor(ti: Tillstand, skarm: Skarm, minimerat: bool) -> Result<(), crate::Fel> {
    let val = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Tunnelo")
            .with_app_id("tunnelo-vard")
            .with_inner_size([420.0, 620.0])
            .with_min_inner_size([360.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "tunnelo-vard",
        val,
        Box::new(move |c| {
            let e = c.egui_ctx.clone();
            ti.satt_vackare(move || e.request_repaint());
            c.egui_ctx.set_visuals(egui::Visuals::dark());
            c.egui_ctx.style_mut(|s| {
                s.spacing.item_spacing = egui::vec2(8.0, 8.0);
                s.spacing.button_padding = egui::vec2(12.0, 7.0);
            });
            if minimerat {
                c.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            Ok(Box::new(Fonster {
                ti,
                skarm,
                eget: String::new(),
                nytt: None,
                fel: None,
                synliga: 0,
                autostart: autostart::pa(),
            }))
        }),
    )
    .map_err(|e| e.to_string().into())
}

struct Fonster {
    ti: Tillstand,
    skarm: Skarm,
    eget: String,
    /// Ett nyss skapat lösenord. Visas en gång, det går inte att få fram igen.
    nytt: Option<String>,
    fel: Option<String>,
    /// Frågor och anslutna sist: vid en ny ska fönstret synas.
    synliga: usize,
    autostart: bool,
}

fn delat_id(id: &str) -> String {
    id.as_bytes().chunks(3).map(|c| String::from_utf8_lossy(c)).collect::<Vec<_>>().join(" ")
}

impl eframe::App for Fonster {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let nu = Instant::now();
        // En kod som gått ut eller prövats för många gånger byts av sig själv.
        if self.ti.titta(|i| i.kod.as_ref().is_some_and(|k| !k.galler(nu))) {
            self.ti.med(|i| i.kod = Some(Kod::ny(nu)));
        }
        let antal = self.ti.titta(|i| i.fragor.len() + i.aktiva.len());
        if antal > self.synliga {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Critical,
            ));
        }
        self.synliga = antal;
        self.aktiva(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
                self.adress(ui, nu);
                ui.separator();
                // Den som styr skärmen når också det här fönstret. En tillfällig
                // hjälpare ska inte kunna ge sig själv lösenord för framtiden.
                if self.ti.titta(|i| i.aktiva.is_empty()) {
                    self.obevakat(ui);
                    ui.separator();
                    self.enheter(ui);
                } else {
                    self.nytt = None;
                    ui.label(
                        RichText::new(t(
                            "Inställningarna är låsta medan någon är ansluten.",
                            "Settings are locked while someone is connected.",
                        ))
                        .weak(),
                    );
                }
                self.logg(ui);
            });
        });
        self.fraga(ctx);
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

impl Fonster {
    /// Alltid synligt medan någon ser skärmen.
    fn aktiva(&self, ctx: &egui::Context) {
        let a = self.ti.titta(|i| {
            i.aktiva
                .iter()
                .map(|a| (a.namn.clone(), a.epost.clone(), a.sedan.elapsed().as_secs() / 60))
                .collect::<Vec<_>>()
        });
        if a.is_empty() {
            return;
        }
        egui::TopBottomPanel::top("aktiva").frame(egui::Frame::new().fill(ROD).inner_margin(10.0)).show(
            ctx,
            |ui| {
                for (namn, epost, min) in a {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(t(
                                    "Din skärm visas och kan styras",
                                    "Your screen is shared and can be controlled",
                                ))
                                .strong()
                                .color(Color32::WHITE),
                            );
                            ui.label(
                                RichText::new(format!("{namn} · {epost} · {min} min")).color(Color32::WHITE),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new(t("Avbryt", "Stop")).strong()).clicked() {
                                self.ti.avbryt();
                            }
                        });
                    });
                }
            },
        );
    }

    fn adress(&mut self, ui: &mut egui::Ui, nu: Instant) {
        if let Some(v) = self.ti.titta(|i| i.varning.clone()) {
            ui.label(RichText::new(v).strong().color(ROD));
            if ui.button(t("Jag har kontrollerat", "I have checked")).clicked() {
                self.ti.med(|i| i.varning = None);
            }
            ui.separator();
        }
        if self.ti.titta(|i| i.pausad() && i.konfig.har_losen() && i.aktiva.is_empty()) {
            ui.label(
                RichText::new(t(
                    "Pausad. Ingen kommer in med lösenordet förrän du släpper på igen.",
                    "Paused. Nobody gets in with the password until you allow it again.",
                ))
                .strong()
                .color(ROD),
            );
            if ui.button(t("Släpp på igen", "Allow again")).clicked() {
                self.fel = self.ti.slapp_pa().err().map(|e| e.to_string());
            }
            ui.separator();
        }
        let (id, nat, kod) = self.ti.titta(|i| {
            (
                i.id.clone(),
                i.nat.clone(),
                i.kod.as_ref().map(|k| (k.text.clone(), (KOD_GALLER.saturating_sub(nu - k.fodd)).as_secs())),
            )
        });
        ui.add_space(4.0);
        let (farg, lage) = match nat {
            Nat::Uppe => (GRON, t("Redo för anslutning", "Ready for connections").to_owned()),
            Nat::Ansluter => {
                (Color32::GRAY, t("Ansluter till Tunnelo…", "Connecting to Tunnelo…").to_owned())
            }
            Nat::Fel(e) => {
                (ROD, format!("{}: {e}", t("Ingen kontakt, försöker igen", "No contact, trying again")))
            }
        };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 5.0, farg);
            ui.label(RichText::new(lage).color(farg));
        });
        ui.add_space(6.0);
        ui.label(t("Datorns id", "Computer ID"));
        let id = id.map_or("–".into(), |i| delat_id(&i));
        ui.horizontal(|ui| {
            ui.label(RichText::new(&id).size(34.0).strong().monospace());
            if ui.button(t("Kopiera", "Copy")).clicked() {
                ui.ctx().copy_text(id.replace(' ', ""));
            }
        });
        let Some((kod, kvar)) = kod.filter(|_| self.ti.titta(|i| i.aktiva.is_empty())) else { return };
        ui.label(t("Engångskod", "One-time code"));
        ui.horizontal(|ui| {
            ui.label(RichText::new(&kod).size(28.0).monospace().color(BLA));
            if ui.button(t("Byt", "Renew")).clicked() {
                self.ti.med(|i| i.kod = Some(Kod::ny(Instant::now())));
            }
        });
        ui.label(
            RichText::new(format!(
                "{} {}:{:02}. {}",
                t("Byts om", "Changes in"),
                kvar / 60,
                kvar % 60,
                t(
                    "Ge den bara till någon du litar på. Du får alltid en fråga innan skärmen visas.",
                    "Only give it to someone you trust. You are always asked before the screen is shared."
                )
            ))
            .weak(),
        );
    }

    fn obevakat(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(t("Nå datorn när ingen är här", "Reach this computer when nobody is here"))
                .strong(),
        );
        let har = self.ti.titta(|i| i.konfig.har_losen());
        if let Some(l) = self.nytt.clone() {
            ui.label(t(
                "Datorns lösenord. Spara det nu, det visas bara den här gången:",
                "The computer's password. Save it now, it is only shown this once:",
            ));
            ui.horizontal(|ui| {
                ui.label(RichText::new(&l).size(17.0).monospace().color(BLA));
                if ui.button(t("Kopiera", "Copy")).clicked() {
                    ui.ctx().copy_text(l);
                }
            });
            if ui.button(t("Jag har sparat det", "I have saved it")).clicked() {
                self.nytt = None;
            }
            return;
        }
        ui.label(
            RichText::new(if har {
                t(
                    "På. Kräver lösenordet och en enhet som godkänts här.",
                    "On. Requires the password and a device approved here.",
                )
            } else {
                t("Av.", "Off.")
            })
            .weak(),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if har {
                    t("Skapa nytt lösenord", "Create new password")
                } else {
                    t("Slå på med ett starkt lösenord", "Turn on with a strong password")
                })
                .clicked()
            {
                let l = losen::nytt_losen();
                if self.satt(Some(&l)) {
                    self.nytt = Some(l);
                }
            }
            if har && ui.button(t("Slå av", "Turn off")).clicked() {
                self.satt(None);
            }
        });
        ui.collapsing(t("Välj eget lösenord", "Choose your own password"), |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.eget)
                    .password(true)
                    .hint_text(t("Minst 14 tecken", "At least 14 characters")),
            );
            if ui.button(t("Spara", "Save")).clicked() {
                let id = self.ti.titta(|i| i.id.clone().unwrap_or("-".into()));
                match losen::bedom(&self.eget, &id) {
                    Ok(()) => {
                        let l = std::mem::take(&mut self.eget);
                        self.satt(Some(&l));
                    }
                    Err(e) => self.fel = Some(svagt(e).into()),
                }
            }
        });
        if ui.checkbox(&mut self.autostart, t("Starta med datorn", "Start with the computer")).changed() {
            self.fel = autostart::satt(self.autostart).err().map(|e| e.to_string());
            self.autostart = autostart::pa();
        }
        if let Some(f) = &self.fel {
            ui.label(RichText::new(f).color(ROD));
        }
    }

    fn satt(&mut self, l: Option<&str>) -> bool {
        self.fel = self.ti.satt_losen(l).err().map(|e| e.to_string());
        if l.is_some() && self.fel.is_none() {
            self.skarm.be_om_lov();
        }
        self.fel.is_none()
    }

    fn enheter(&mut self, ui: &mut egui::Ui) {
        let e = self.ti.titta(|i| i.konfig.enheter.clone());
        ui.label(RichText::new(t("Godkända enheter", "Approved devices")).strong());
        if e.is_empty() {
            ui.label(RichText::new(t("Inga än.", "None yet.")).weak());
        }
        for g in e {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(&g.namn);
                    ui.label(RichText::new(&g.fingeravtryck).small().weak().monospace());
                });
                if ui.button(t("Ta bort", "Remove")).clicked() {
                    self.fel = self.ti.glom_enhet(&g).err().map(|e| e.to_string());
                }
            });
        }
    }

    fn logg(&self, ui: &mut egui::Ui) {
        let l = self.ti.titta(|i| i.logg.iter().cloned().collect::<Vec<_>>());
        ui.collapsing(t("Händelser", "Events"), |ui| {
            l.iter().for_each(|r| {
                ui.label(RichText::new(r).small());
            })
        });
    }

    fn fraga(&self, ctx: &egui::Context) {
        let f = self.ti.titta(|i| {
            i.fragor
                .first()
                .map(|f| (f.nr, f.enhet.namn.clone(), f.enhet.fingeravtryck(), f.epost.clone(), f.satt))
        });
        let Some((nr, namn, avtryck, epost, satt)) = f else { return };
        egui::Modal::new("fraga".into()).show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.heading(t("Släppa in den här enheten?", "Let this device in?"));
            ui.label(RichText::new(&namn).size(18.0).strong());
            ui.label(format!("{}: {epost}", t("Konto, enligt servern", "Account, according to the server")));
            ui.label(format!("{}: {avtryck}", t("Enhetens kod", "Device code")));
            ui.label(format!("{} {}.", t("Den kan", "It knows"), sattets_namn(satt)));
            ui.add_space(6.0);
            ui.label(t(
                "Den ser hela skärmen och kan använda tangentbord, mus och urklipp.",
                "It sees the whole screen and can use the keyboard, mouse and clipboard.",
            ));
            if satt == Satt::Losen {
                ui.label(
                    RichText::new(t(
                        "Enheten kan därefter ansluta när ingen är här.",
                        "After this the device can connect when nobody is here.",
                    ))
                    .color(BLA),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(RichText::new(t("Neka", "Refuse")).strong()).clicked() {
                    self.ti.svara(nr, false);
                }
                if ui.button(t("Godkänn", "Approve")).clicked() {
                    self.ti.svara(nr, true);
                }
            });
        });
    }
}

pub fn svagt(e: Svagt) -> &'static str {
    match e {
        Svagt::Kort => t("För kort: använd minst 14 tecken.", "Too short: use at least 14 characters."),
        Svagt::Enformigt => t(
            "För lätt att gissa: använd fler olika tecken.",
            "Too easy to guess: use more different characters.",
        ),
        Svagt::Vanligt => t(
            "För vanligt: undvik kända ord och datorns id.",
            "Too common: avoid well-known words and the computer ID.",
        ),
    }
}

/// För kommandoraden.
pub fn enhetslista(k: &Konfig) {
    for (rubrik, l) in [(t("Godkända", "Approved"), &k.enheter), (t("Väntar", "Waiting"), &k.vantar)] {
        println!("{rubrik}:");
        l.iter().for_each(|e| println!("  {}  {}", e.fingeravtryck, e.namn));
    }
}
