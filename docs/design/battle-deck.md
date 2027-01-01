# The battle deck

A battle's controls round its picture, always there: the custom screen's chips and buttons, OK, the custom gauge, each
side's HP, and in the fight the hand and (by touch) a pad. Nothing of it slides in or out for a banner. The user chose it from
mockups on 2026-12-25 ("i like always on deck"). It is the Modern battle style's layout (Settings, Battle
style; docs/design/app-ui.md §6); Enhanced and Original have the game's own screens in its place, as they were (with Mouse and
touch, a setting of theirs alone: the deck always takes both).

## 1. What it is, and isn't

The deck is a second view of what the custom screen shows and a second way to the same choices. Every item that takes
a choice is a pointer's `Target` (docs/design/custom-screen-actions.md §5), and what is chosen goes through the
player's own layer (`nettai_battle::custom::Layer`) as from the picture. So the simulation, a tick's input, replays,
netplay and the games' content know nothing of it: two players can each have either layout, and a replay is the same.

- **The model and its layout** are the library's: `nettai_frontend::deck`. `Deck::items` says each item and its place in
  the host's units. What is drawn, what a pointer finds and where the keys go are read from that one list.
- **The app** (`crates/nettai/src/battle/deck.rs`) adds names, pictures and key hints, and **`ui/deck.slint`** draws each
  item in its place.
- **The picture** leaves out what the deck shows (`Renderer::bare`): the custom screen's window, the HP box, the
  gauge, the next chip's name, the emotion window, the time limit, the chatbox, the telops and the "????" of a trap
  that is set. It keeps what belongs to the field: the numbers under the navis, the chips over a navi's head.

## 2. The items

| Item | On the custom screen | In the fight |
|---|---|---|
| Cards | The game's ten cells, in one row, or upright five to a row: the hand in its slots, a picked one with its number; in the last two, as in the game, the Dust chute, Shuffle, Arm Change, the capsules or EXE4's dark chips, where the hand has no chips there. A cell the game hides (past what the hand can hold) isn't there; one that could hold a chip and has none is an empty frame | The queue: the chips after the next one, lined up to its button, the nearest first, each the size it had in the hand and looking as it did there. The chips not picked are gone |
| By OK, at the cards' end (upright at OK's left) | What the game has by OK: Beast Out and Unite (a Chaos Unison's too, with its own art); and EXE6's Cross | Custom: with a keyboard, a gamepad or a mouse a tab under the turn's as the gauge is full; by touch a button, dim till then, where the classic pad's R is, over the next chip upright, and sideways under the opponent's telop |
| Right | OK, with the time left to press it where the round has a limit, and how many chips it sends of the five it can, with a mark for each, or with none picked how many of the last hand it keeps; then Waiting until the fight goes on | The next chip: a press uses it. In a window both are a card larger than the hand's, with room for the longest damage (`300+60×2`), the next chip's key under it as theirs are, and the field is raised over them |
| Top | Each player's plate, with the navi's face and HP; the turn | The turn, on the custom gauge |

- **The plates** (from mockups of 2026-12-28 and 2026-12-30) mirror each other, bordered in black as the gauge between
  them is: red and blue lines clashed with the faces' own colors. At the outer end is the game's own emotion window (`figures::windowed`), its pixels
  as they are and as high as the plate, nothing of it cut but its frame: a face, and what is behind it running on toward the
  HP and fading to the plate's black. EXE4's and EXE5's bring the box beside the face, whose lines, flames or spike are the
  background there; EXE6's have none, and their background's color runs on. The face says the emotion: there is no name of
  it, and no color of it on the border. (The redrawn head in the emotion's colors was here first, with its name on a strip
  under it: one expression for all of them.) A navi whose game drew no face has MegaMan's, as EXE4's others than MegaMan do
  in the game's own window. The opponent's plate shows only what the field does of theirs, Full Synchro while its aura is seen. The
  opponent's name isn't on the battle at all. The turns left in a beast's or a soul's form are on a black tab of the plate's
  under the face, in its side's color, as the buttons say them (BEAST ×3), only while in one, to its last turn's 0; before it they are on Beast Out's button, which is Beast Over's, with its own art,
  once they are spent. The HP is a large number, and its bar is at the plate's foot, from the face's edge, its ends leaning as
  the plate's corner does, with no edge of its own and its lost part solid; both are red at a quarter. HP that goes a little at
  a time, as a worn-out navi's, it keeps up with. The gauge is black round as the
  plates are, goes to black where it meets them (not in a row of its own), with the edge it has got to
  bright all the way, and what it shows and its words fade over to the next: full it is the game's, green with
  stripes going by, white for a moment as it fills up.
- **A plate changes with the choice** (`nettai_frontend::coming`): it shows a Cross, a beast, a soul (a Chaos Unison as
  one) or another member of the party, its face, HP and turns, from the moment it is chosen on the custom screen, or a
  switch taken on in the fight, and not from the middle of the animation as the game does. The opponent's shows theirs
  from the turn's start: what is chosen on their screen is theirs to know. A member's HP is there at once, where the
  game's number rolls from the other's.
- **The strip at the top** is the custom gauge, joined to both plates, with the turn written over its middle and what fills it going by behind; upright
  it is a row of its own under them. The turn stays there on the custom screen, the gauge
  empty, arrows in the color it fills in (its speed's) lighting toward the turn from both its ends, until the player has sent their choice: then they are dim and still, and OK's place says Waiting.
  Until a turn has begun it says how many are left with it ("13 turns left", the last in red), its banner saying its
  number next. A match's last turn is Final turn, in red: the strip fills with its fight's time, the seconds left on it, up to
  Time up. The fight has no Custom, as the game's gauge opens nothing there.
- **The battle stopped** for the custom screen: the field is dark under the deck, and the time left is on OK (a number by
  the turn read as another turn), dark and red for the last ten seconds.
- **The menu** has by touch a small button of its own with a gear: upright in the bottom left corner under the pad, else at the left, across from Custom.
- **The connection** of an online match shows only when it matters: a warning under the strip by the opponent's plate (upright over the strip's start) while it is poor and a moment
  after (`LinkHistory::warns`), and while the link is down, how long in the opponent's HP's place. A press on the
  opponent's plate opens its panel at any time.
- **A line of the host's** (the wait for an opponent, docs/design/app-ui.md §2.108) goes under the strip, between the
  telops; upright in the row under the field, after a navi's switch there, a description taking its place (`Room::notice`).
- **The custom gauge** (from mockups of 2026-12-31) is flat, right up to the plates with no fade or line there. It fills in white, its end an arrow with two more ahead of it, and the turn dark over it. One that fills fast is FastGauge's yellow with three arrows ahead, a slow one SlowGauge's green with one, for as long
  as it does (`CustomGauge::rate`). As a chip changes that, while the game has its arrow at its gauge, a tab under it
  names it, and arrows in flat steps of that color, white at their head, run along all of it in the filling's place, quickly or slowly (picked from mockups). Full it stays in its color, with dark
  stripes going by and a flash in Custom's color as it fills, the turn on dark in one shape with Custom's tab under it.
- **EXE6's Crosses** are a list, one under the other as in the game, each its key, its name and at its end its picture, cut as the build editor's tiles are, up from the Cross button with the hand to be seen beside
  it (upright in the chips' place), while that button is on. With one
  chosen the button has it, and a press un-chooses it, the picks kept, instead of opening the list.
- **A Program Advance** (picked from mockups on 2026-12-30) is made in the hand (`Deck::advance`), in the game's own
  time. On OK the picks go to the queue's places left of OK's. As the game names a part, its card lights where it is;
  the rest are dim. With all of them lit they stand up together. Then they close up, and as the game names what they
  make they are one card, as wide as they were, with a flash and a ring going out from it, its whole name on it, and
  PROGRAM ADVANCE sweeps in with it on a tab over it (`Kind::Advance`). The flash and the sweep go by the battle's
  ticks since (`Item::since`), so a replay paused, slowed or sought shows them as they were. As the game's banner
  goes, the tab sweeps out and the card shrinks to one of the queue's. No game has a picture of one: its card has its
  parts' side by side (`Pictures::advance`), as wide or small as it is, in the queue and on the next chip's button
  too, and the action's color round it. Only its player sees it made.
- **A description** (R, a right-click, a finger held) shows whole over the field's foot, and stays: it follows
  the cursor from card to card, into the form list and onto its button, which has the form chosen's, its text alone
  changing, and chips are picked under it. With the cursor
  on nothing that has one it is empty (a moment after, so that a pointer crossing from card to card doesn't blank it; by
  touch it keeps what was held). Only the same
  again (R, a right-click, a finger held) and sending the hand close it.
- **A trap or the like that is set** is on its player's plate: the player's own by its icon, the opponent's by the icon
  the game has over them for a chip it doesn't name, a "?" (the player's own too, where its telop said "????" to both:
  EXE4's random trap, `Battle::trap_set`). `Deck::items` never gives the opponent's chip. As it is set,
  in another's place too (`Battle::sets_trap`), it comes lit in its side's
  color with a ring going out from it (Reduce motion: at once).
- **A telop** of a chip that doesn't dim the battle is under the opponent's plate, laid out as the dimming band is, its cut corner toward the middle: its art
  up to the border at its user's side and gone into the side's color, which goes to black as a plate does, toward its whole name and its damage beside it, as the game names the opponent's; the player's own is in no telop there. One used while another's is up comes
  in the same way, the same chip again too (`Telops::count`), and that one leaves then, ahead of it, as any does. It moves as a counter hit's plate does, but less far: in from its side, slowing, fading in, lit white and with a ring
  going out from it; and on the same way as it fades out (Reduce motion: at once). A Program Advance has its card's picture, here and on
  the dimming band: those of the chips in its recipe side by side. A chip that dims the battle has the band of 2.0.1.
- **A counter hit** (`Kind::CounterHit`) is a plate with leaning ends between the telops, under them upright, in the color
  of who landed it (`hud::Message::CounterHit` has the side; the game's own words, which the picture leaves out, don't
  say). Its words are English in every language, as the Legacy Collections have them. It comes from their side, a slash goes out to each end of it, and it leaves
  the same way on, toward who was hit.
- **With no chip left** the next chip's button isn't there. (Its key still takes a finger, which may hold it yet for the
  chip just used.)
- **Cutting in**: while the player's next chip can (`Battle::next_chip_cuts_in`), its button says so, with its
  key, a light coming and going over it.
- **The next chip's card is OK's yellow** while a press uses it, at once or as
  the navi's step ends (`Battle::takes_chip`, or it cuts in), its words dark on it, and dark and not to be clicked while none does: on the
  hand's own ground it didn't look like something to press.
- **A chip's card** has the game's own small icon for it at its top with its name, to scan the hand by as on the game's own
  screen; its art whole under them, up to the line round the card at both sides; its code, element and damage at the foot (the damage white: the telops have it in the original's colors, it and what is added to it orange, the "×2" of a doubled one white); its place in the picks where its icon was, once it is picked. A picked card stands up out of the hand,
  and one the pointer or the keys are on a little; the keys under them stay.
  On a phone held sideways, whose cards are narrow, the code is by the icon and the name under the art. The next chip's
  button in the fight is laid out the same, with its key at the top right, as on OK
  and Custom.
- **HD chip art** (always, as the deck is Modern's): a chip's picture on its card, in a telop and on the dimming band is the Legacy Collection's
  redrawn one, from its launcher's chip gallery (`nettai_extract::gallery`; the game's recipe says which is which chip's: `extract/redrawn.luau`), read from the install and scaled to the size
  it is shown at (`nettai_render::chip_pictures`). The game's own custom screen and the build editor show it too. A chip
  the gallery hasn't (BatCannon, and EXE6's dark chips, which are plain in the game), and every chip where the game's ROMs aren't read
  from the install (a browser's or a phone's copies, loose ROM files), keeps the game's picture.
  In the list of Crosses each has its gallery picture's head on its color, as on the CROSS button, nearly without color once it is
  used. So have the build editor's tiles. The game's own window alone has the faces of the collection's own Cross
  window (`Gallery::form_portraits`: cut off its bar, by the gray one that says how much of the bar shows through), on its bars,
  under our lettering.
  A form's other art is the gallery's (each game's `portraits.toml` says which picture, and the part of it): on Beast Out's button, up to the line round it as a card's is, always the version's own beast (or Beast Over's; a Cross chosen or listed in Beast Out has its beast's art, and on the button its beast's name) and on a soul's; and a party's navis' on its switches. A Chaos Unison has art of
  its own (`alternates` there). An element's icon is the one in the gallery's bar under a chip's picture, in the game's own window too. The list calls each Cross by what tells it from the
  others ("Tomahawk"), whatever the setting.
  A chip the gallery has none of, whose picture in the game is another chip's in other colors (most dark chips, the
  navis' own attacks), has the other's in those colors: the recipe asks
  which it is (`art.recolors`), or names it where the two differ in more (Dark Bomb is Mini Bomb's, the capsules White
  Capsule's), and `nettai_extract::chip_art` makes it as it is shown. Dark Plus and Dark Recovery say something no other
  chip does, so they are pictures of the games' own (below). EXE4's and EXE5's DeltaRay, and EXE5's BigHook, MetrKnuk, CrossDiv and WhiCapsl, have
  the picture EXE6's have, which is the same.
  EXE4's other Giga chips, and EXE5's with the same pictures (BugCharge, BugCurse, HolyDrem), are our own copies
  (the games' `chip_art/` folders): their official art, which is known only at 230 by 197, made 504 by 432 by a network taught
  on the gallery's pictures made as small, and into JPEGs, as that art was. EXE5's ChaosLrd and LeadRaid are our own copies too,
  from the item cards that give them (the collection has the cards), without the cards' captions. Its BassAnly, Phoenix and DethPhnx are
  known only as printed in a guide, and OmegaRkt only from a small scan of a guide's page: they are restored from the
  scans, laid over them to match, and the first three given the game's colors. Its Bass is BassAnly's in Bass's colors.
- **The Cross chosen**: its button has it, lit as a pick is, with a cross in its corner: a press takes it back.
- **The Regular chip** has a REG tag on its card's top edge on the custom screen, and none in the queue.
- **A soul's chip** (EXE4's, first in the hand of who unites) has the soul's own art, there being no other of it.
- **A hand kept** (OK with no chip picked) is in the queue again with its own codes (`Deck::hand_of`).
- **The other navi's HP** is hidden while the player's navi is blind, as the numbers are.
- **A party battle** has the two switches as one block on their player's own side (from mockups of 2026-12-31): each with its
  navi's emotion window, its HP beside that and the bar under both, and under the block, at its left edge, how many changes the
  round still has (`Places::party`). They were the halves of a tile as wide as the plate, which a finger missed.
  - In a window they are one over the other under the player's plate, each as big as Custom's button on a phone, their keys at
    their corners. The player's own telop goes over them while it is up (no switch is made then).
  - On a phone held sideways they are the same, right over the pad, and the menu's button is over them under the plate.
  - Upright they are in a row with Custom, the three as wide as each other, between the queue and the pad, which is lower by what
    they need; on the custom screen at the left under OK. Watched, with no pad, they are on the strip under the field.
  A finger has a little more than each (`reach`). By touch a switch takes only a finger that comes down on it: a thumb that slides
  onto it from another button switches nothing (`TouchPad`).

**The buttons beside the cards** (picked from mockups on 2026-12-28) are in a card's order: the name and its key on one line, the
picture under it. Cross with none chosen shows the faces of those there are; one chosen is wholly in the picks' color, with
a cross by its name. With nothing to unite with, Unite's picture is empty.

## 2.0 The banners

A turn's banner is less high than the band of a chip that dims the battle, on the same middle line (`Room::dimming`).

A turn's start, the last turn, the time up, the damage judge, a round's start in a set and a result are bands across the
whole window, over the navis' heads (`Kind::Banner`), in the app's words; the picture leaves the game's out. The engine
says what is announced (`Battle::announcement_for`), and a band is up within the game's own banner's time: nothing of it
holds the battle up. How they are drawn on their way is `crates/nettai/src/battle/bands.rs`.

- **Each sweeps in** as the app's own sweeps do (200 ms, a lit edge, its color soft behind it), its words where they
  stay, over the one before it. A turn's sweeps out the same way (120 ms); a
  round's end, far higher, in 260 ms, slow at both ends.
- **The judge**: red comes from the left and blue from the right over Time up, and meet at an edge that leans. Each side's
  number is the damage it took, as a tab at the top says, by its navi's art at its end. What is on a half moves with
  its edge, which has no line, as a cut in's hasn't. They stay until the result: then each goes
  out to its side, and the result's words are there under them.
- **A match's last result stays up** until the match's own result has come over it from the same side
  (`Battle::result_told`; docs/design/app-ui.md §6, "After a match"): there is no bare field and no black between them.
- **A result** is its words alone, large, on the stripes its winner's half of the match's own result has (gray on a draw).
  It has no art: with some at one end it looked like a chip's telop (picked from mockups on 2026-12-28), and the
  winner's comes with the match's result.
- **Time up, the judge and the result have one place** (`Announcement::ends_battle`): across the field, a
  little over half as high as it is, on its middle or a little over the window's, whichever is higher; each over the one before it. The battle is dark behind them (`DeckView.end-shade`), as nobody plays any more.
- **The strip stays** while one is up, as the plates do, and once the round is decided it stays as it was then. Custom is
  hidden, but upright, where no band is over its button.
- **The emotion stays** on the plate after a round is decided, where the game's goes with its result.
- With **Reduce motion** they are there and gone at once.
- **The deck comes and goes with the picture**, from black as a battle starts and to it as one ends, by the picture's own
  steps (`render::screen_fade`, `DeckView.stage`): all of it but a match's last result, which stays.

## 2.0.1 The dimming band

The telop of a chip that dims the battle is a band across the whole window, from under the plates down to the field
(`Kind::Dimming`; `crates/nettai/src/battle/dimming.rs`), red for the left side and blue for the right, as the panels
are. It is up as long as the game's own telop is: nothing of it holds the battle up. "Cut in" is only what a chip does
that is played into another's dimming.

- **A chip that dims the battle** sweeps its band in from its user's side: its art at that side, gone into the
  side's color, which goes to black past the words as a telop's does, with a black line along its top and its foot and black at its slanted end; and beside the art, toward the middle and clear of it, its whole name with its damage under it. "????" and no art where the game hides it. The bar just over the line at its foot is
  the time left to cut in on it, by the engine's own test (`Battle::cut_in_left`); there is none on a chip that can't be
  cut in on (`Battle::telop_takes_cut_in`).
- **A cut-in taken** (`Battle::cutting_in`, `Kind::CutIn`) shows at once as a slanted CUT IN from its player's side; the
  game shows its telop only once the first's ends. Then the band's edge goes over from there, and the cut-in has the
  greater part, the chip it cut in on the rest, in its colors still (it attacks after). Its words
  keep their size: they go out toward its side before the edge as far as its art can spare, and the edge cuts off what is left of them.
- **Cut in on again**, it goes back the other way, the new chip in the place of its user's first, which the game drops.
  There are never more than two.
- **The one that waited attacks last**, with no telop of its own, as in the game. As the band leaves, it is there under
  its user's plate as a telop is (the band was over it: it doesn't slide in), with a black NEXT flag, in its side's color, hung from it (`Battle::attacks_after`, a `Kind::Telop` that is `dim`), and leaves as its own attack starts, as
  a telop does.
- **Gregar and Falzar** hide the game's custom gauge and emotion window while they play (`Battle::hud_hidden`), and
  everything of the deck's goes with them: the plates with the HP (which the game leaves up), the strip, the Custom
  button, the hand and a chip that attacks after, all at once and back at once. The number under a navi stays, and by touch the buttons do.
- **Its words keep their size** as it is cut in on: they are as large from the start as lets the name fit what is left
  then. The edge covers the damage where there is no room for it, and moves the other player's name along.
- **It sweeps out** as a turn's banner does, the way its newer chip came in (120 ms), as the attack starts.
- The part of a chip's picture shown is `[dimming]`'s in the game's `portraits.toml`: how far down it, by chip.
- Held sideways, a phone has no room over the field: there the band is low, over the field's first row.
- With **Reduce motion** it is there and gone at once.

## 2.1 Motion and text

- A chip is followed by the slot it was dealt in (`Item::slot`): on OK the picks go to their places in the queue, and
  as a chip is used the queue moves up and the next goes to its button (`Glides`, `crates/nettai/src/battle/deck.rs`). The
  next comes whole, as its card, and grows to the button's size on its way; the used one goes out to the right ahead of
  it and fades.
- A new deal's cards, the forms and a description show in their places, a deal's one after another.
- Shuffle: the hand goes through one order after another as the game's does, eight of them four ticks apart, each card
  snapping into its place, until it lands on the new one, which lights (`Glides::shuffle`). The picked chips and the
  Regular one stay, and so do OK and the keys. With Reduce motion the old hand stays till the new one is there.
- A chip Arm Change takes goes from its place in the hand, which it leaves empty, into the button's, growing to all of it, and back
  when it is given back (`Item::held`). OK and the keys stay as they are while a button of the rules is at work. Unite has the
  turns its unison is for by its name, as Beast Out has its own.
- As a party's navi changes, its plate and its switch trade places, each going over from the one's shape to the other's (`Trade`).
- What the keys or the mouse are on has the app's cursor, the brackets off its corners, and no line of its own.
- The Dust chute, Shuffle and Arm Change are drawn by the app (`Sign`) on stripes: the game's pictures of them are their
  names over again. EXE5's capsules are chips, and cards as the hand's are; one that is used has the number of the chip
  it is mixed into, and that chip has its picture on its art's corner, in the fight too (`Item::mixed`).
- A soul's turns left are on the plate as a beast's are, by the word Soul: the face says whose.
- What the mouse or the focus is on rises and is lit, goes down as it is pressed (a card goes straight up to where a picked one stands), and a pick lights its card. The HP bar
  leaves what was lost a moment. Custom is lit as the gauge fills and breathes while it waits, and OK is lit at each of
  the last ten seconds.
- Each piece has its own row in the window's list for the whole battle (`rows`), so one that comes or goes (a telop)
  sets off nothing in the others.
- None of it holds a press or the battle up, and Reduce motion turns all of it off.
- The mouse's cursor is a hand over what a click takes now.
- A name too long for its place is drawn smaller, not cut. A description runs on as its language does, without the
  game's own line breaks.

## 3. Playing it

- **Mouse**: a click is a click on the picture's own targets. In the fight Custom, the next chip and the switches take
  clicks; moving and the buster are the keyboard's.
- **The number row**: 1 to 9 and 0 pick the chips and press the buttons in the hand's ten cells, and take them back; - and
  = press the buttons beside them (the Cross list's, which opens and closes it, and Beast Out's; Unite's by -, with no
  list in its games), and while the list is open 1 on choose its Crosses from the top, in either layout (`Player::press_key`), where the player has bound the key to nothing. In a window
  a card has its key under it, a button at the end of its name. With a gamepad each button shows the one it has there,
  drawn as the Controls page draws it, and a line under the cards says which choose, take back and open the details.
- **A chip picked** is wholly in the action's color, its place in the picks in its icon's; in the fight's queue
  it is a card as any.
- **Touch**: the same, and the fight's pad: a solid cross of four directions (there is no diagonal in the games) and
  the buster. The pad takes each finger for itself, and a thumb that slides past the cross keeps its direction.
  Held sideways the cross is wider than the column, and the queue starts after it, up to the buster; upright the pad,
  the next chip and the buster have the room of the cards' second row.
  The two battle layouts are played alike: each button is where the classic pad has the GBA's button it is. The cross is
  the same one (`CrossKey`, `ui/cross.slint`), of the same size in the same place; Custom is at R's, the next chip at A's,
  the buster at B's, left of A and no higher (so sideways it isn't over the field).
- **Keyboard and gamepad**: the directions go to the nearest item that way, by where the items are; past the end of a row
  they go round it. A chooses, B or SELECT (Backspace) takes the last pick back, START presses OK from
  anywhere (it closes the form list first; a keyboard's, Enter, goes from a card in focus to OK, and chooses in the form list), R opens the description, L is the no-running
  message. UP from the top row opens the form list, as in EXE6; B closes it. The fight's keys are as they were.
- **The focus with a keyboard** shows once a direction or A asks for it, and goes when the mouse or the number row is
  used; with a gamepad it always shows. The number row's keys leave it where it was.
- **A key held as the screen changes** is nobody's until it is let go, so a direction held in the fight doesn't move
  the focus as the custom screen opens.

## 4. The layouts

Three, by the window (`deck::Shape`): **Wide** (a window), **Sideways** (a phone held sideways, or the UI scaled up)
and **Upright**. The picture is the largest whole multiple of the game's pixels that has the field over the deck
(`stage::deck_fit`; the setting for the picture's size still holds it), or the next one up where that cuts eight columns at most off the field's two sides (a phone held upright), the field's foot just over the deck: the frame
fills its room, the field raised in it (`compose::Size::with_room`). It runs under a phone's notch and home bar to the screen's edges; the deck keeps to the
  safe area. Upright, the picture ends where the deck starts.

In a window three buttons or more share the cards' height; on a phone each keeps a finger's 44 and the third goes up
beside the field.

## 5. Replays and their videos

A replay is shown as a battle is (`Viewer::set_deck`): the deck of the side watched is followed every tick, so a seek
lands on the deck as it was played. It takes no presses and shows no keys. On a phone upright it has the
fight's pad, lit as the player watched holds it; elsewhere it has none.

**What it shows is its tick's.** Everything that moves on the deck, in a match too, is worked out in Rust from the
battle's time (`battle/motion.rs`, `DeckItem.moves`), and nothing in `deck.slint` animates by itself: so it stands still
while a replay is paused and goes at its speed. Where a replay is landed on, the 240 ticks before are played once more,
silently (`Viewer::once_more`), through the same code, so what was under way there is under way. The viewer, its small
picture, the seek bar's previews and a video all do so.

- **The seek bar's previews** are drawn as a video's frames are, at 284 by 160 units (`battle/shots.rs`).
- **A replay's tile** has the deck in its still, by the same code, in a room of 1200 by 800 units.

- **The other player's small picture** has its own deck, in a room of 1200 by 800 units made small.
- **Both on one screen**: the plates, the gauge and the banners are shared, and each player's hand is under their own
  side (`deck::Seat`: `Left` and `Right`), in two short rows; upright, one hand under the other.
- **A video** has the same components, drawn off the screen (`battle/pictured.rs`): the thread that makes it has a Slint
  platform of its own, and draws `DeckPicture` with Slint's software renderer on a clear ground.
  `nettai_frontend::video` lays that over each frame (`Over`). Its pictures are 16:9: 720, 1080 or 1440 high; of two
  side by side, 540, 720 or 1080. The other styles' videos are the game's frame, as they were.

## 6. Tests

- `a_deck_landed_on_is_as_it_was_played` (by name: it needs the ROMs) lands about a replay of each game and compares every
  value drawn with playing straight there. `previews_have_the_deck` (likewise) draws the seek bar's previews.
- `a_videos_decks` (nettai's, run by name: it needs the ROMs) makes a video of each kind from a recorded set.

- `crates/nettai-frontend/src/deck/tests.rs` plays all three games on every layout, by the keys alone and by the pointer
  alone: a whole turn, EXE6's Crosses, Beast Out and Dust chute, EXE4's and EXE5's souls with Shuffle, Arm Change, the
  capsules and ten cards, a Program Advance, a hand kept, a trap and its telop as each player sees them, a party's
  switch, keys held over a change; that the keys reach every item from every other,
  and that no two presses are over each other.
- `NETTAI_TOUR_ONLY=deck` in the screenshot pass (docs/app.md §13) takes a turn's pictures of the game selected
  (`NETTAI_TOUR_SCALE=150`: sideways; `NETTAI_TOUR_DECK=telops`: a dimming chip and a trap, `foe`: the opponent's
  traps, `full`: ten cards or a party, `advance`: a Program Advance as it is made). It is walked only where it is named.
