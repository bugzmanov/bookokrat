# pdf_password.tape
about Password-protected PDF (password "bookokrat"): opening asks for the password, Esc cancels, a wrong password is rejected, the right one unlocks pages, outline and search.

# The fixture sits alone in its folder, so the book list holds this one file.
pdf tests/testdata/encrypted/vhs_password.pdf

# Initial load needs more time for app startup
wait 1000
desc App opened an encrypted PDF. Expect: password prompt over the book list, no page rendered.
screenshot prompt

escape
wait 200
desc Pressed Esc. Expect: prompt closed, book list focused, no document open.
screenshot cancelled

# Reopen from the book list, then type keys that are shortcuts everywhere else
return
wait 300
key q
key space
key ?
key z
wait 200
desc Reopened from the list and typed "q ?z". Expect: prompt with 4 bullets; the keys did not quit or open help.
screenshot masked_input

return
wait 300
desc Submitted the wrong password. Expect: field emptied, red "Incorrect password. Try again.", prompt still open.
screenshot wrong_password

key b
key o
key o
key k
key o
key k
key r
key a
key t
return
wait 500
desc Entered "bookokrat". Expect: prompt gone, page 1 of 4 rendered, outline in the sidebar.
screenshot unlocked

key l
wait 300
desc Next page. Expect: page 2 of the decrypted document.
screenshot page_2

# Search indexing reopens the file on its own
key /
wait 300
key v
key a
key u
key l
key t
return
wait 500
desc Searched the book for "vault". Expect: one hit per page, taken from decrypted text.
screenshot search

escape
wait 200
key q
