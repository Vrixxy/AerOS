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

## Good to know

- Only text is sent, up to 16 KB.
- Nothing is served while AerOS is locked; the phone gets "Unlock AerOS
  first".
- Five wrong codes in a row block requests for a minute.
- The connection is plain HTTP on your own network. Anyone on that network
  who can watch its traffic could read what is sent, so leave it off on
  public Wi-Fi.
- The address can change when the router hands out a new one; Settings
  always shows the current address.
