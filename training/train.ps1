param([switch]$NewTatoeba)
# Run inside a separate working copy if you want to keep an existing set of weights.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $env:PYTHONUTF8 = '1'
    $python = Join-Path $root ".venv\Scripts\python.exe"
    function Invoke-XhimStep([string]$Program, [string[]]$Arguments) {
        & $Program @Arguments
        if ($LASTEXITCODE -ne 0) { throw "Failed: $Program $Arguments" }
    }
    # Check the native training tools before starting the long GPU run.
    Invoke-XhimStep "cargo" @("build","--locked","--profile","workbench","-p","xhim-tools")
    $fetch = @("training/fetch.py")
    if ($NewTatoeba) { $fetch += "--new-tatoeba" }
    Invoke-XhimStep $python $fetch
    Invoke-XhimStep $python @("training/prepare.py")
    Invoke-XhimStep $python @("training/lexicon.py")
    Invoke-XhimStep $python @("training/dictionaries.py")
    Invoke-XhimStep $python @("training/contexts.py")
    Invoke-XhimStep $python @("tests/check_data.py")
    Invoke-XhimStep $python @("-u","training/language_data.py")
    Invoke-XhimStep "cargo" @("xhim","corpus")
    Invoke-XhimStep $python @("-u","training/train_grams.py")
    Invoke-XhimStep $python @("-u","training/train_keys.py")
    Invoke-XhimStep $python @("-u","training/train_review.py")
    Invoke-XhimStep $python @("-u","training/train_phonetic.py")
    Invoke-XhimStep $python @("-u","training/train_words.py")
    Invoke-XhimStep $python @("-u","training/train.py")
    Invoke-XhimStep $python @("-u","training/train_context.py")
    Invoke-XhimStep $python @("-u","training/adapt_terms.py")
    Invoke-XhimStep $python @("-u","training/adapt_terms.py","--dictionary")
    # Mine ranking examples with exactly the weights deployed for inference.
    Invoke-XhimStep $python @("training/export.py")
    Invoke-XhimStep $python @("-u","training/rank.py")
    Invoke-XhimStep "cargo" @("xhim","check")
} finally { Pop-Location }
