# R8 rules applied to the instrumented UAT APK when it targets the minified
# `uat` build (-PswarmTestBuildType=uat). Test code is never shrunk.
-dontobfuscate
-dontoptimize
-dontshrink
-ignorewarnings
