from pathlib import Path
import hashlib,plistlib,os
root=Path(__file__).resolve().parent.parent
build_number=os.environ.get('THERMO_BUILD', (root/'Config/BuildNumber.txt').read_text().strip() if (root/'Config/BuildNumber.txt').exists() else '31')
# Single source of truth: Config/Version.txt (semver, Docs/VERSIONING.md) + Config/BuildNumber.txt.
import re
version=(root/'Config/Version.txt').read_text().strip()
if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?',version):raise SystemExit('Config/Version.txt is not semver: '+version)
# Optional update settings (Docs/UPDATES.md): feed base URL and trusted Ed25519 public keys, one per line.
def lines(name):
 p=root/'Config'/name
 return [l.strip() for l in p.read_text().splitlines() if l.strip() and not l.strip().startswith('#')] if p.exists() else []
feed=(lines('UpdateFeedURL.txt') or [''])[0]
keys=lines('UpdatePublicKeys.txt')
def ident(x):return hashlib.sha1(x.encode()).hexdigest()[:24].upper()
def q(x):return '"'+x.replace('\\','\\\\').replace('"','\\"')+'"'
objects={}
def add(name,value):objects[ident(name)]=value;return ident(name)
app=ident('app');ext=ident('ext')
appProduct=add('appProduct','{isa = PBXFileReference; explicitFileType = wrapper.application; path = Thermo.app; sourceTree = BUILT_PRODUCTS_DIR;}')
extProduct=add('extProduct','{isa = PBXFileReference; explicitFileType = "wrapper.app-extension"; path = ThermoWidgets.appex; sourceTree = BUILT_PRODUCTS_DIR;}')
refs=[]
for target,files in [('app',sorted(root.glob('Sources/ThermoApp/*.swift'))),('ext',sorted(root.glob('Sources/ThermoWidgets/*.swift')))]:
 builds=[]
 for path in files:
  f=str(path.relative_to(root));ref=add(f,'{isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = '+q(f)+'; sourceTree = "<group>";}');refs.append(ref)
  builds.append(add(f+'Build','{isa = PBXBuildFile; fileRef = '+ref+';}'))
 add(target+'Phase','{isa = PBXSourcesBuildPhase; buildActionMask = 2147483647; files = ('+','.join(builds)+',); runOnlyForDeploymentPostprocessing = 0;}')
package=add('package','{isa = XCLocalSwiftPackageReference; relativePath = .;}')
productsByTarget={}
for target,names in [('app',['ThermoCore','CThermo']),('ext',['ThermoCore'])]:
 deps=[];builds=[]
 for name in names:
  product=add(target+name,'{isa = XCSwiftPackageProductDependency; productName = '+name+';}');deps.append(product)
  builds.append(add(target+name+'Build','{isa = PBXBuildFile; productRef = '+product+';}'))
 productsByTarget[target]=','.join(deps)+','
 add(target+'Frameworks','{isa = PBXFrameworksBuildPhase; buildActionMask = 2147483647; files = ('+','.join(builds)+',); runOnlyForDeploymentPostprocessing = 0;}')
# Xcode may register its product before the installer runs. Include the icon
# in Copy Bundle Resources, so that product is complete before signing/indexing.
icon=add('appIcon','{isa = PBXFileReference; lastKnownFileType = image.icns; path = "App/Assets/ThermoAppIcon.icns"; sourceTree = "<group>";}');refs.append(icon)
iconBuild=add('appIconBuild','{isa = PBXBuildFile; fileRef = '+icon+';}')
for target in ['app','ext']:
 files=iconBuild+',' if target=='app' else ''
 add(target+'Resources','{isa = PBXResourcesBuildPhase; buildActionMask = 2147483647; files = ('+files+'); runOnlyForDeploymentPostprocessing = 0;}')
products=add('products','{isa = PBXGroup; children = ('+appProduct+','+extProduct+',); name = Products; sourceTree = "<group>";}')
group=add('group','{isa = PBXGroup; children = ('+','.join(refs+[products])+',); sourceTree = "<group>";}')
proxy=add('proxy','{isa = PBXContainerItemProxy; containerPortal = '+ident('project')+'; proxyType = 1; remoteGlobalIDString = '+ext+'; remoteInfo = ThermoWidgets;}')
dependency=add('dependency','{isa = PBXTargetDependency; target = '+ext+'; targetProxy = '+proxy+';}')
copy=add('copyBuild','{isa = PBXBuildFile; fileRef = '+extProduct+'; settings = {ATTRIBUTES = (RemoveHeadersOnCopy,);};}')
embed=add('embed','{isa = PBXCopyFilesBuildPhase; buildActionMask = 2147483647; dstPath = ""; dstSubfolderSpec = 13; files = ('+copy+',); name = "Embed App Extensions"; runOnlyForDeploymentPostprocessing = 0;}')
common={'SDKROOT':'macosx','MACOSX_DEPLOYMENT_TARGET':'15.0','SWIFT_VERSION':'5.0','ARCHS':'arm64','ONLY_ACTIVE_ARCH':'YES','CODE_SIGN_STYLE':'Manual','CODE_SIGN_IDENTITY':'-','DEVELOPMENT_TEAM':'','ENABLE_HARDENED_RUNTIME':'NO','SWIFT_OPTIMIZATION_LEVEL':'-O','CLANG_ENABLE_MODULES':'YES','SWIFT_EMIT_LOC_STRINGS':'YES','ENABLE_APP_INTENTS_METADATA_EXTRACTION':'YES'}
def configs(name,settings):
 ids=[]
 for mode in ['Debug','Release']:
  d=common|settings
  c=add(name+mode,'{isa = XCBuildConfiguration; buildSettings = {'+' '.join(k+' = '+q(v)+';' for k,v in d.items())+'}; name = '+mode+';}');ids.append(c)
 return add(name+'ConfigList','{isa = XCConfigurationList; buildConfigurations = ('+','.join(ids)+',); defaultConfigurationIsVisible = 0; defaultConfigurationName = Release;}')
projectConfig=configs('project',{})
appConfig=configs('app',{'PRODUCT_NAME':'Thermo','PRODUCT_BUNDLE_IDENTIFIER':'cz.sgdovin.Thermo','INFOPLIST_FILE':'Config/App-Info.plist','GENERATE_INFOPLIST_FILE':'NO'})
extConfig=configs('ext',{'PRODUCT_NAME':'ThermoWidgets','PRODUCT_BUNDLE_IDENTIFIER':'cz.sgdovin.Thermo.widgets','INFOPLIST_FILE':'Config/Widget-Info.plist','GENERATE_INFOPLIST_FILE':'NO','CODE_SIGN_ENTITLEMENTS':'Config/Widget.entitlements','APPLICATION_EXTENSION_API_ONLY':'YES','SKIP_INSTALL':'YES'})
add('ext','{isa = PBXNativeTarget; buildConfigurationList = '+extConfig+'; buildPhases = ('+ident('extPhase')+','+ident('extFrameworks')+','+ident('extResources')+',); buildRules = (); dependencies = (); packageProductDependencies = ('+productsByTarget['ext']+'); name = ThermoWidgets; productName = ThermoWidgets; productReference = '+extProduct+'; productType = "com.apple.product-type.app-extension";}')
add('app','{isa = PBXNativeTarget; buildConfigurationList = '+appConfig+'; buildPhases = ('+ident('appPhase')+','+ident('appFrameworks')+','+ident('appResources')+','+embed+',); buildRules = (); dependencies = ('+dependency+',); packageProductDependencies = ('+productsByTarget['app']+'); name = ThermoDesktop; productName = ThermoDesktop; productReference = '+appProduct+'; productType = "com.apple.product-type.application";}')
add('project','{isa = PBXProject; attributes = {LastUpgradeCheck = 2700;}; buildConfigurationList = '+projectConfig+'; compatibilityVersion = "Xcode 14.0"; developmentRegion = en; knownRegions = (en,Base,); mainGroup = '+group+'; productRefGroup = '+products+'; projectDirPath = ""; projectRoot = ""; packageReferences = ('+package+',); targets = ('+app+','+ext+',);}')
proj=root/'ThermoDesktop.xcodeproj';proj.mkdir(exist_ok=True);(proj/'project.pbxproj').write_text('// !$*UTF8*$!\n{archiveVersion = 1; classes = {}; objectVersion = 56; objects = {\n'+'\n'.join(k+' = '+v+';' for k,v in objects.items())+'\n}; rootObject = '+ident('project')+';}\n')
scheme=proj/'xcshareddata/xcschemes';scheme.mkdir(parents=True,exist_ok=True)
(scheme/'ThermoDesktop.xcscheme').write_text('<?xml version="1.0"?><Scheme LastUpgradeVersion="2700" version="1.3"><BuildAction parallelizeBuildables="YES" buildImplicitDependencies="YES"><BuildActionEntries><BuildActionEntry buildForTesting="YES" buildForRunning="YES" buildForProfiling="YES" buildForArchiving="YES" buildForAnalyzing="YES"><BuildableReference BuildableIdentifier="primary" BlueprintIdentifier="'+app+'" BuildableName="Thermo.app" BlueprintName="ThermoDesktop" ReferencedContainer="container:ThermoDesktop.xcodeproj"/></BuildActionEntry></BuildActionEntries></BuildAction><LaunchAction buildConfiguration="Release" launchStyle="0" useCustomWorkingDirectory="NO" ignoresPersistentStateOnLaunch="NO" debugDocumentVersioning="YES" allowLocationSimulation="YES"><BuildableProductRunnable runnableDebuggingMode="0"><BuildableReference BuildableIdentifier="primary" BlueprintIdentifier="'+app+'" BuildableName="Thermo.app" BlueprintName="ThermoDesktop" ReferencedContainer="container:ThermoDesktop.xcodeproj"/></BuildableProductRunnable></LaunchAction><ArchiveAction buildConfiguration="Release" revealArchiveInOrganizer="YES"/></Scheme>')
for name,info in [('App',{'CFBundleExecutable':'$(EXECUTABLE_NAME)','CFBundleIdentifier':'$(PRODUCT_BUNDLE_IDENTIFIER)','CFBundleName':'Thermo','CFBundleDisplayName':'Thermo','CFBundleInfoDictionaryVersion':'6.0','CFBundleDevelopmentRegion':'en','CFBundleIconFile':'ThermoAppIcon.icns','CFBundlePackageType':'APPL','CFBundleVersion':build_number,'CFBundleShortVersionString':version,'NSPrincipalClass':'NSApplication','LSUIElement':False,'NSLocalNetworkUsageDescription':'Thermo zobrazuje měření z vašich spárovaných Maců v místní síti.','NSBonjourServices':['_thermo._tcp'],'CFBundleURLTypes':[{'CFBundleURLName':'Thermo Host','CFBundleURLSchemes':['thermo']}],'LSMinimumSystemVersion':'15.0','ThermoUpdateFeedURL':feed,'ThermoUpdatePublicKeys':keys}),('Widget',{'CFBundleExecutable':'$(EXECUTABLE_NAME)','CFBundleIdentifier':'$(PRODUCT_BUNDLE_IDENTIFIER)','CFBundleName':'Thermo','CFBundleDisplayName':'Thermo','CFBundleInfoDictionaryVersion':'6.0','CFBundleDevelopmentRegion':'en','CFBundlePackageType':'XPC!','CFBundleVersion':build_number,'CFBundleShortVersionString':version,'NSExtension':{'NSExtensionPointIdentifier':'com.apple.widgetkit-extension'},'LSMinimumSystemVersion':'15.0'})]:
 (root/'Config'/(name+'-Info.plist')).write_bytes(plistlib.dumps(info))
(root/'Config/Widget.entitlements').write_bytes(plistlib.dumps({'com.apple.security.app-sandbox':True,'com.apple.security.temporary-exception.files.home-relative-path.read-only':['/Library/Application Support/Thermo/WidgetSnapshots/']}))
