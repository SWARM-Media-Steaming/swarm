// The MediaLibrary component for the headless BrightScript runner: callFunc
// runs the real functions. A plain call there gets the global `m`, so that is
// where the library keeps its state (m.bundle and what it works out from it,
// names no screen uses). Load components/app/MediaLibrary alongside this.
const FUNCTIONS = [
    "Adopt", "Status", "Clear", "Page", "Search", "Cards", "Grid", "Group", "PreviewEntry", "Entry",
    "Extras", "NextEpisode", "HasShow", "Suggest",
].map((name) => `library${name}`);
// Subs, with no answer to hand back.
const SUBS = ["libraryClear", "librarySearch"];

const FAKE_LIBRARY = `
function LibraryEntries()
    if GetGlobalAA().bundle = invalid then return []
    return GetGlobalAA().bundle.entries
end function
function FakeLibrary(bundle = invalid)
    libraryClear()
    GetGlobalAA().bundle = bundle
    return {
        callFunc: function(name, params)
${FUNCTIONS.map((name) => SUBS.includes(name)
        ? `            if name = "${name}" then ${name}(params)`
        : `            if name = "${name}" then return ${name}(params)`).join("\n")}
            return invalid
        end function
    }
end function
`;

module.exports = { FAKE_LIBRARY };
