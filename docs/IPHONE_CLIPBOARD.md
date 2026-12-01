# iPhone clipboard

AerOS can swap clipboards with an iPhone on the same Wi-Fi network through
two iOS Shortcuts. It needs no app on the phone.

## Turn it on

In AerOS, open **Settings > Account** and switch on **iPhone clipboard**.
The box under it shows the **Address** (for example `192.168.1.23:8642`)
and a six-digit **Code**. **New code** replaces the code; the old one stops
working.

## Shortcut 1: send the iPhone clipboard to AerOS

In the Shortcuts app, make a new shortcut with two actions:

1. **Get Clipboard**
2. **Get Contents of URL**
   - URL: `http://ADDRESS/clip`, using the address from Settings
   - Method: **POST**
   - Headers: add `X-Code` with the code from Settings
   - Request Body: **File**, set to **Clipboard**

Run it and the text appears on AerOS's clipboard with a "Copied from your
phone" notification.

## Shortcut 2: copy AerOS's clipboard to the iPhone

1. **Get Contents of URL**
   - URL: `http://ADDRESS/clip?code=CODE`
   - Method: **GET**
2. **Copy to Clipboard**

## Shortcut: Send to AerOS (photos and files, like AirDrop)

Pick photos or files on the iPhone, tap Share, then **Send to AerOS**.
Pictures land in `/home/Pictures`, everything else in `/home/Downloads`,
and AerOS shows a notification.

1. New shortcut, name it **Send to AerOS**.
2. Tap the (i) details button and turn on **Show in Share Sheet**. Set it to
   receive **Images** and **Files** (and Media/PDFs if you like).
3. **Repeat with Each** item in **Shortcut Input**, and inside it:
   1. **If** *Repeat Item* > *File Extension* **is** `heic`
      - **Convert** *Repeat Item* **to JPEG**
      - **Set Variable** `Item` to *Converted Image*
   2. **Otherwise**
      - **Set Variable** `Item` to *Repeat Item*
   3. **End If**
   4. **Get Contents of URL**
      - URL: `http://ADDRESS/file`
      - Method: **POST**
      - Headers: `X-Code` = `CODE`, and `X-Name` = *Item* > *Name*, a dot,
        then *Item* > *File Extension* (for example `IMG_1234.jpg`)
      - Request Body: **File**, set to *Item*
4. **End Repeat**, then optionally **Show Notification** "Sent to AerOS".

The HEIC step matters because AerOS reads JPEG and PNG, not Apple's HEIC.
A name that is already taken gets " (2)" added. Files up to 512 MB.

## Good to know

- Clipboard text is up to 16 KB; files up to 512 MB.
- Nothing is served while AerOS is locked; the phone gets "Unlock AerOS
  first".
- Five wrong codes in a row block requests for a minute.
- The connection is plain HTTP on your own network. Anyone on that network
  who can watch its traffic could read what is sent, so leave it off on
  public Wi-Fi.
- The address can change when the router hands out a new one; Settings
  always shows the current address.
