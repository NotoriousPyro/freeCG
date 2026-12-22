import UIKit

class HomeViewController: UIViewController {
    func open() { let next = DetailViewController() }
}

class DetailViewController: UIViewController, UITableViewDelegate {}

class Badge: UIView {}

class Fader: NSObject, UIViewControllerTransitioningDelegate {}
