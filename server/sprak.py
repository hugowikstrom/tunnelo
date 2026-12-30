"""Texterna som används på flera sidor. Övriga står på båda språken i mallen."""

SPRAK = {"sv": "Svenska", "en": "English"}

TEXTER = {
    "sv": {
        "tagline": "Dina datorer, var du än är",
        "tillbaka": "Tillbaka",
        "logga_ut": "Logga ut",
        "om": "Om",
        "logga_in": "Logga in",
        "mailadress": "Mejladress",
        "skicka_kod": "Skicka inloggningslänk",
        "ange_kod": "Kolla din mejl",
        "kod_mailad": "Vi skickade en inloggningslänk till",
        "lank_oppna_samma": "Öppna länken i den här webbläsaren — inloggningen sker här.",
        "lank_vantar": "Väntar på att du klickar länken…",
        "lank_fel_annan": "Länken måste öppnas i samma webbläsare där du angav din mejladress.",
        "lank_ogiltig": "Länken är ogiltig eller har gått ut.",
        "annan_adress": "Annan adress",
        "setup_undertitel": "första start — skapa administratör",
        "setup_titel": "Välkommen! Skapa administratör",
        "setup_hjalp": "Ange mejladressen som ska vara admin och lösenordet från installationen. Den här webbläsaren blir känd och behöver inte logga in igen. Mejl för andra användare ställs in efteråt, under Konfiguration.",
        "admin_mail": "Administratörens mejladress",
        "valj_sprak": "Välj språk",
        "ta_bort": "Ta bort",
        "lagg_till_anvandare": "Lägg till användare",
        "lagg_till": "Lägg till",
        "anvandare": "Användare",
        "skyddad": "skyddad",
        "ssh_anslutningar": "SSH-anslutningar",
        "ny_anslutning": "Ny anslutning",
        "magic_titel": "Logga in på Tunnelo",
    },
    "en": {
        "tagline": "Your computers, wherever you are",
        "tillbaka": "Back",
        "logga_ut": "Log out",
        "om": "About",
        "logga_in": "Log in",
        "mailadress": "Email address",
        "skicka_kod": "Send login link",
        "ange_kod": "Check your email",
        "kod_mailad": "We sent a login link to",
        "lank_oppna_samma": "Open the link in this browser — you'll be logged in here.",
        "lank_vantar": "Waiting for you to click the link…",
        "lank_fel_annan": "The link must be opened in the same browser where you entered your email.",
        "lank_ogiltig": "The link is invalid or has expired.",
        "annan_adress": "Different address",
        "setup_undertitel": "first run — create administrator",
        "setup_titel": "Welcome! Create administrator",
        "setup_hjalp": "Enter the email address that will be admin and the password from the installation. This browser is then remembered. Email for other users is set up afterwards, under Configuration.",
        "admin_mail": "Admin email address",
        "valj_sprak": "Choose language",
        "ta_bort": "Remove",
        "lagg_till_anvandare": "Add user",
        "lagg_till": "Add",
        "anvandare": "Users",
        "skyddad": "protected",
        "ssh_anslutningar": "SSH connections",
        "ny_anslutning": "New connection",
        "magic_titel": "Log in to Tunnelo",
    },
}


def t(nyckel, lang="sv"):
    """Texten på det språket, annars på svenska, annars nyckeln själv."""
    sv = TEXTER["sv"]
    return TEXTER.get(lang, sv).get(nyckel) or sv.get(nyckel, nyckel)
